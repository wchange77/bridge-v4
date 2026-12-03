import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { lstatSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { releaseError, reportFailure } from './release-diagnostics.mjs';

const SYSTEM = 'S-1-5-18';
const ADMINISTRATORS = 'S-1-5-32-544';
const privileged = [SYSTEM, ADMINISTRATORS];
const FULL_CONTROL = 0x1f01ff;
const DIRECTORY_RX = 0x200a9;
const FILE_RW = 0x2019f;
const SYNCHRONIZE = 0x100000;

export function checkWindowsAcl(snapshot, sid) {
  for (const [kind, rights] of [['directory', DIRECTORY_RX], ['file', FILE_RW]]) {
    const acl = snapshot[kind];
    assert(!acl.reparse, kind + ' has a Windows reparse point');
    assert(acl.protected, kind + ' ACL inherits permissions');
    assert(privileged.includes(acl.owner), kind + ' owner can change its ACL outside the machine policy');
    assert(Array.isArray(acl.entries) && acl.entries.length === 3, kind + ' ACL must have exactly three access rules');
    const bySid = new Map(acl.entries.map(ace => [ace.sid, ace]));
    assert.equal(bySid.size, 3, kind + ' ACL contains duplicate access rules');
    for (const admin of privileged) {
      const ace = bySid.get(admin);
      assert(ace?.type === 'AccessAllowed' && ace.mask === FULL_CONTROL &&
        (ace.flags === 0 || kind === 'directory' && ace.flags === 3), kind + ' lacks an explicit machine-admin rule');
    }
    const person = bySid.get(sid);
    assert(person?.type === 'AccessAllowed' && person.flags === 0 &&
      (person.mask & ~SYNCHRONIZE) === rights, kind + ' grants the selected user missing or excessive rights');
  }
}

export function checkUnixMode(directory, file, uid) {
  assert.equal(directory.uid, 0, 'Machine lock directory must be owned by root');
  assert.equal(directory.gid, 0, 'Machine lock directory must be in the system group');
  assert.equal(directory.mode & 0o7777, 0o755, 'Machine lock directory mode must be 0755');
  assert.equal(file.uid, uid, 'Machine lock file owner differs from the selected uid');
  assert.equal(file.mode & 0o7777, 0o600, 'Machine lock file mode must be 0600');
  assert.equal(file.nlink, 1, 'Machine lock file must have one hard link');
}

const windowsSnapshot = String.raw`
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
# The parent may run in PowerShell 7 with a different module search path.
Import-Module (Join-Path $PSHOME 'Modules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1')
function Snapshot([string]$path) {
  $item = Get-Item -Force -LiteralPath $path
  if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
    throw "A machine-lock path has a Windows reparse point"
  }
  $acl = Get-Acl -LiteralPath $path
  $sections = [Security.AccessControl.AccessControlSections]"Access,Owner"
  $raw = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorSddlForm($sections))
  [PSCustomObject]@{
    reparse = $false
    protected = $acl.AreAccessRulesProtected
    owner = $raw.Owner.Value
    entries = @(foreach ($ace in $raw.DiscretionaryAcl) {
      [PSCustomObject]@{
        sid = $ace.SecurityIdentifier.Value
        type = $ace.AceType.ToString()
        flags = [int]$ace.AceFlags
        mask = $ace.AccessMask
      }
    })
  }
}
$path = $env:BRIDGE_LOCK_AUDIT_PATH
if (!$path) {
  $path = Join-Path ([Environment]::GetFolderPath("CommonApplicationData")) "BridgeDesktop\personal.lock"
}
$parent = Split-Path -Parent $path
$directory = Snapshot $parent
$file = Snapshot $path
[PSCustomObject]@{
  path = $path
  directory = $directory
  file = $file
  sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
} | ConvertTo-Json -Compress -Depth 5
`;

function checkedCommand(program, args, env = process.env) {
  const result = spawnSync(program, args, {
    env, encoding: 'utf8', windowsHide: true, timeout: 10_000, maxBuffer: 64 * 1024,
  });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, basename(program) + ' could not verify the lock permissions');
  return result.stdout;
}

function verifyWindows(path, principal) {
  const winSystem = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32');
  const powershell = join(winSystem, 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  const payload = Buffer.from(windowsSnapshot, 'utf16le').toString('base64');
  const snapshot = JSON.parse(checkedCommand(powershell, [
    '-NoProfile', '-NonInteractive', '-EncodedCommand', payload,
  ], { ...process.env, BRIDGE_LOCK_AUDIT_PATH: path ?? '' }));
  const sid = principal ?? snapshot.sid;
  assert(/^S-1-(?:[0-9]+-){2,}[0-9]+$/i.test(sid), 'Use the selected Windows user SID as --principal');
  const expectedSid = sid.toUpperCase();
  assert(!privileged.includes(expectedSid), 'Select the personal user SID, separate from a machine-admin group');
  const parent = dirname(snapshot.path);
  assert(lstatSync(parent).isDirectory(), 'Machine lock parent must be a directory');
  const file = lstatSync(snapshot.path);
  assert(file.isFile() && file.nlink === 1, 'Machine lock must be a single-link regular file');
  for (const item of [parent, snapshot.path]) {
    checkedCommand(join(winSystem, 'icacls.exe'), [item, '/verify']);
  }
  checkWindowsAcl(snapshot, expectedSid);
  return { path: snapshot.path, checks: ['icacls', 'protected-acl', 'machine-owner', 'exact-user-access'] };
}

function verifyUnix(path, principal) {
  const root = process.platform === 'darwin' ? '/Library/Application Support' : '/var/lib';
  path ??= join(root, 'BridgeDesktop', 'personal.lock');
  const uidText = principal ?? process.env.SUDO_UID ?? String(process.getuid());
  assert(/^[0-9]{1,10}$/.test(uidText) && Number(uidText) < 0xffffffff, 'Use a numeric uid as --principal');
  const directory = lstatSync(dirname(path));
  assert(directory.isDirectory(), 'Machine lock parent must be a directory');
  const file = lstatSync(path);
  assert(file.isFile(), 'Machine lock must be a regular file');
  checkUnixMode(directory, file, Number(uidText));
  return {
    path, checks: ['root-directory', 'file-mode', 'file-owner', 'single-link'],
    permissions: {
      directory: { mode: '0755', uid: directory.uid, gid: directory.gid },
      file: { mode: '0600', uid: file.uid, gid: file.gid },
    },
  };
}

export function verifyPersonalLock(path, principal) {
  assert(['win32', 'linux', 'darwin'].includes(process.platform), 'Unsupported machine-lock platform');
  return process.platform === 'win32' ? verifyWindows(path, principal) : verifyUnix(path, principal);
}

function parseArgs(args) {
  const options = {};
  for (let i = 0; i < args.length; i += 2) {
    const [flag, value] = args.slice(i, i + 2);
    const key = flag === '--path' ? 'path' : flag === '--principal' ? 'principal' : null;
    assert(key && value && !value.startsWith('--') && !(key in options),
      'Usage: verify-personal-lock.mjs [--path ABSOLUTE_PERSONAL_LOCK] [--principal SID_OR_UID]');
    options[key] = value;
  }
  if (options.path) {
    const name = basename(options.path);
    assert(isAbsolute(options.path) && (process.platform === 'win32' ? name.toLowerCase() : name) === 'personal.lock',
      'Use an absolute path ending in personal.lock');
  }
  return options;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const { path, principal } = parseArgs(process.argv.slice(2));
    const result = verifyPersonalLock(path, principal);
    console.log(JSON.stringify({ schema: 1, operation: 'personal-lock', passed: true, platform: process.platform, ...result }));
  } catch (error) {
    reportFailure('personal-lock', releaseError('Machine lock permissions', error,
      'Check the local file path, the intended user, and the machine lock owner and permissions.'));
  }
}
