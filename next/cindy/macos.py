from pathlib import Path
import json,os,plistlib,subprocess,struct,uuid
version=json.loads(Path(__file__).with_name('version.json').read_text(encoding='utf-8'))['desktop']
os.chdir(Path(__file__).resolve().parent.parent/'.work')
p=Path('build-100/mac-shell/舰桥.app/Contents')
f=p/'Info.plist'
meta=plistlib.loads(f.read_bytes())
meta.update(CFBundleName='crush',CFBundleDisplayName='crush · 舰桥',CFBundleShortVersionString=version,CFBundleVersion=version,CFBundleIdentifier='work.bridge.vessel',CFBundleExecutable='BridgeVessel',CFBundleIconFile='bridge.icns')
exe=p/'MacOS/Electron'
# Mirror the upstream host's usage keys. System prompts and user grants remain mandatory.
meta.update(
    NSLocalNetworkUsageDescription='查找并连接已授权的舰艇，查看局域网设备、共享任务和插件市场。',
    NSMicrophoneUsageDescription='在你启用语音输入或录屏时使用麦克风。',
    NSAudioCaptureUsageDescription='在你启用录屏或远程桌面音频时采集电脑声音。',
    NSDesktopFolderUsageDescription='按你的指示在桌面文件夹中读取或保存工作文件。',
    NSDocumentsFolderUsageDescription='按你的指示在文稿文件夹中读取或保存工作文件。',
    NSDownloadsFolderUsageDescription='按你的指示在下载文件夹中读取或保存工作文件。',
    NSAppleEventsUsageDescription='仅在你选择导入或导出联系人时与通讯录交互。',
    NSContactsUsageDescription='仅在你选择导入或导出联系人时读取或更新通讯录。',
)
if exe.exists():
    # Give the new ARM64 build a distinct identity before signing. An in-place
    # resource update preserves the already installed executable.
    if exe.is_symlink() or not exe.is_file() or (p/'MacOS/BridgeVessel').exists():
        raise ValueError('Expected a fresh Electron shell')
    data=bytearray(exe.read_bytes())
    magic,cpu,_,kind,count,size,_,_=struct.unpack_from('<8I',data)
    if magic!=0xfeedfacf or cpu!=0x0100000c or kind!=2 or size>len(data)-32:
        raise ValueError('Expected an arm64 Mach-O executable')
    offset=32
    ids=[]
    for _ in range(count):
        cmd,n=struct.unpack_from('<II',data,offset)
        if n<8 or n%8 or offset+n>size+32:raise ValueError('Invalid Mach-O command')
        if cmd==0x1b and n==24:ids.append(offset+8)
        offset+=n
    if offset!=size+32 or len(ids)!=1:raise ValueError('Expected one LC_UUID')
    at=ids[0]
    original=uuid.UUID(bytes=bytes(data[at:at+16]))
    data[at:at+16]=uuid.uuid5(original,meta['CFBundleIdentifier']).bytes
    target=p/'MacOS/BridgeVessel'
    with target.open('xb') as binary:
        binary.write(data)
    target.chmod(0o755)
    exe.unlink()
asar=p/'Resources/app.asar'
digest=subprocess.check_output(['node','-e',"""console.log(require('crypto').createHash('sha256').update(require('./cindy-100/node_modules/@electron/asar').getRawHeader(process.argv[1]).headerString).digest('hex'))""",str(asar)],text=True).strip()
meta['ElectronAsarIntegrity']={'Resources/app.asar':{'algorithm':'SHA256','hash':digest}}
meta.pop('CFBundleURLTypes',None)
meta.pop('CFBundleDocumentTypes',None)
f.write_bytes(plistlib.dumps(meta))
data=(p/'Resources/icon.png').read_bytes()
icon=b'ic09'+struct.pack('>I',len(data)+8)+data
(p/'Resources/bridge.icns').write_bytes(b'icns'+struct.pack('>I',len(icon)+8)+icon)
for sub in (p/'Frameworks').glob('Electron Helper*.app/Contents/Info.plist'):
 d=plistlib.loads(sub.read_bytes())
 d['CFBundleIdentifier']=d['CFBundleIdentifier'].replace('com.github.Electron','work.bridge.vessel')
 d['CFBundleDisplayName']=d['CFBundleDisplayName'].replace('Electron','舰桥') if 'CFBundleDisplayName' in d else '舰桥 Helper'
 sub.write_bytes(plistlib.dumps(d))
print('macOS prepared',digest[:12])
