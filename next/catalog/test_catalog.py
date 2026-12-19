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
    def test_locked_net_kit_rejects_in_place_changes(self):
        release = catalog.NET_KIT
        manifest = {**self.manifest, 'id': release['id'], 'version': release['version']}
        with self.assertRaisesRegex(ValueError, 'without a new version'):
            catalog.pack_files({'ghost.json':json.dumps(manifest).encode(), 'main.js':b'changed'},release['id'])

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

    def test_revision_probe_and_later_commit(self):
        old=catalog.catalog(self.root)
        rev=old['revision']
        self.assertEqual(catalog.catalog(self.root,known=rev),{'revision':rev,'unchanged':True})
        (self.plugin/'main.js').write_text('temporary change')
        self.assertTrue(catalog.catalog(self.root,known=rev)['unchanged'])
        self.commit()
        changed=catalog.catalog(self.root,known=rev)
        self.assertNotEqual(changed['revision'],rev)
        self.assertNotEqual(changed['items'][0]['digest'],old['items'][0]['digest'])

    def test_malformed_rows_do_not_hide_good_packages(self):
        self.entries([None,42,{'name':[]},{'name':None},self.entry])
        self.commit()
        result=catalog.catalog(self.root)
        self.assertEqual(result['skipped'],4)
        self.assertEqual([i['id'] for i in result['items']],['crush-demo'])

    def test_malformed_manifest_does_not_hide_good_packages(self):
        bad=self.root/'plugins/crush-broken'
        bad.mkdir()
        (bad/'main.js').write_text('')
        self.entries([{'name':'crush-broken','source':'plugins/crush-broken'},self.entry])
        for value in [[], {**self.manifest,'id':'crush-broken','tools':[{}]},
                      {**self.manifest,'id':'crush-broken','tools':[{'name':'same'},{'name':'same'}]},
                      {**self.manifest,'id':'crush-broken','name':'crush'}]:
            (bad/'ghost.json').write_text(json.dumps(value))
            self.commit()
            result=catalog.catalog(self.root)
            self.assertEqual(result['skipped'],1)
            self.assertEqual([i['id'] for i in result['items']],['crush-demo'])

    def test_searchable_tool_names_match_the_archive(self):
        self.manifest['tools']=[{'name':'read_doc'},{'name':'display_item'}]
        (self.plugin/'ghost.json').write_text(json.dumps(self.manifest))
        self.commit()
        row=catalog.catalog(self.root)['items'][0]
        self.assertEqual(row['toolNames'],['read_doc','display_item'])
        self.assertEqual(row['tools'],2)


if __name__=='__main__':
    unittest.main()
