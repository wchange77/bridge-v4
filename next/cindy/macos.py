from pathlib import Path
import os,plistlib,subprocess,struct
os.chdir(Path(__file__).resolve().parent.parent/'.work')
p=Path('build/mac-shell/舰桥.app/Contents')
f=p/'Info.plist'
meta=plistlib.loads(f.read_bytes())
meta.update(CFBundleName='crush',CFBundleDisplayName='crush · 舰桥',CFBundleShortVersionString='0.5.8',CFBundleVersion='0.5.8',CFBundleIdentifier='work.bridge.vessel',CFBundleExecutable='BridgeVessel',CFBundleIconFile='bridge.icns')
exe=p/'MacOS/Electron'
if exe.exists():exe.rename(p/'MacOS/BridgeVessel')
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
