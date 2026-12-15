from pathlib import Path
import os,plistlib,subprocess,struct,uuid
os.chdir(Path(__file__).resolve().parent.parent/'.work')
p=Path('build/mac-shell/舰桥.app/Contents')
f=p/'Info.plist'
meta=plistlib.loads(f.read_bytes())
meta.update(CFBundleName='crush',CFBundleDisplayName='crush · 舰桥',CFBundleShortVersionString='0.5.10',CFBundleVersion='0.5.10',CFBundleIdentifier='work.bridge.vessel',CFBundleExecutable='BridgeVessel',CFBundleIconFile='bridge.icns')
exe=p/'MacOS/Electron'
meta['NSLocalNetworkUsageDescription']='查找并连接已授权的舰艇，查看局域网设备、共享任务和插件市场。'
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
digest=subprocess.check_output(['node','-e',"""console.log(require('crypto').createHash('sha256').update(require('./cindy/node_modules/@electron/asar').getRawHeader(process.argv[1]).headerString).digest('hex'))""",str(asar)],text=True).strip()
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
