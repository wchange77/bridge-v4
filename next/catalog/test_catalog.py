import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
import zipfile
import io
import base64

src=Path(__file__).with_name('crush_catalog.py')
spec=importlib.util.spec_from_file_location('crush_catalog',src)
catalog=importlib.util.module_from_spec(spec)
spec.loader.exec_module(catalog)


class CatalogTest(unittest.TestCase):
    def setUp(self):
        folder=tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root=Path(folder.name)
        self.git('init','-b','main')
        self.market=self.root/'.agents/plugins/marketplace.json'
        self.market.parent.mkdir(parents=True)
        self.plugin=self.root/'plugins/crush-demo'
        self.plugin.mkdir(parents=True)
        self.entry={'name':'crush-demo','source':'./plugins/crush-demo'}
        self.entries([self.entry])
        self.manifest={'schemaVersion':3,'id':'crush-demo','version':'1.0.0','name':'Crush Demo','entry':'main.js'}
        (self.plugin/'ghost.json').write_text(json.dumps(self.manifest))
        (self.plugin/'main.js').write_text('throw Error("the catalog must not execute a plugin");')
        self.commit()

    def git(self,*args):
        subprocess.run(['git','-C',str(self.root),*args],capture_output=True,check=True)

    def entries(self,items):
        self.market.write_text(json.dumps({'plugins':items}))

    def commit(self):
        self.git('add','.')
        self.git('-c','user.name=Test','-c','user.email=test@example.invalid','commit','-m','Catalog fixture')

    def test_drafts_are_ignored_until_commit(self):
        old=catalog.catalog(self.root)
        self.entries([])
        self.assertEqual(catalog.catalog(self.root),old)
        self.commit()
        self.assertEqual(catalog.catalog(self.root)['items'],[])

    def test_metadata_and_installer_share_exact_content(self):
        meta=catalog.catalog(self.root)['items'][0]
        archive=catalog.catalog(self.root,meta['id'],meta['digest'])
        with zipfile.ZipFile(io.BytesIO(base64.b64decode(archive['base64']))) as z:
            self.assertEqual(json.loads(z.read('ghost.json'))['name'],'crush · Demo')
            self.assertEqual(sorted(z.namelist()),['ghost.json','main.js'])
        (self.plugin/'main.js').write_text('updated')
        self.commit()
        with self.assertRaises(ValueError):
            catalog.catalog(self.root,meta['id'],meta['digest'])

    def test_unlisted_duplicate_and_reserved_paths(self):
        self.entries([self.entry,self.entry,{'name':'crush-vessel','source':'./plugins/crush-vessel'},
                      {'name':'crush-invalid','source':'../private'}])
        self.commit()
        r=catalog.catalog(self.root)
        self.assertEqual(len(r['items']),1)
        self.assertEqual(r['skipped'],3)

    def test_private_files_make_package_unavailable(self):
        (self.plugin/'.local-data').write_text('test only')
        self.commit()
        self.assertEqual(catalog.catalog(self.root)['items'],[])

    def test_source_identity_must_match_the_registry(self):
        self.manifest['id']='crush-different'
        (self.plugin/'ghost.json').write_text(json.dumps(self.manifest))
        self.commit()
        self.assertEqual(catalog.catalog(self.root)['skipped'],1)


if __name__=='__main__':
    unittest.main()
