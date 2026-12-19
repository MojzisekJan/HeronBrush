#!/usr/bin/env python3
"""Exercise native import dialogs and inspect real app snapshots and packaged assets."""
import argparse, json, os, subprocess, sys
from pathlib import Path
from run_native import require

repo=Path(__file__).resolve().parents[2]
parser=argparse.ArgumentParser();parser.add_argument('--root',type=Path,default=Path('/tmp/heron-native-model-check'));parser.add_argument('--multi',action='store_true');parser.add_argument('--case',action='append',choices=['import-obj','import-glb','model-rotation','model-scale']);args=parser.parse_args();root=args.root.resolve()
assets=root/'models';subprocess.run([sys.executable,str(repo/'examples/editor-checks/make_model_fixtures.py'),str(assets)]+(['--multi'] if args.multi else []),check=True)
originals={path:path.read_bytes() for path in assets.iterdir() if path.is_file()}
env={**os.environ,'HERON_BRUSH_IN_APP_FILES':'1'}
cases=[('import-obj','triangle.obj',None),('import-glb','triangle.glb',None),('model-rotation','triangle.obj','"angles" "0 90 0"'),('model-scale','triangle.obj','"modelscale" "2"')]
if args.case:cases=[case for case in cases if case[0] in args.case]
for case,asset,property_check in cases:
    output=root/case
    subprocess.run([sys.executable,str(repo/'examples/editor-checks/run_native.py'),str(repo/f'examples/editor-checks/native-{case}.script'),'--cwd',str(assets),'--shots',str(output)],env=env,check=True)
    for path, data in originals.items():
        require(path.read_bytes() == data, f'Source asset changed: {path.name}')
    snapshots = {name: json.loads((output/f'{name}.json').read_text())
                 for name in ['base', 'changed', 'undo', 'redone']}
    for original, replay in [('base', 'undo'), ('changed', 'redone')]:
        for key in ['map', 'imported_models']:
            require(snapshots[original][key] == snapshots[replay][key],
                    f'{case}: {replay} did not restore {key}')
    models = snapshots['changed']['imported_models']
    require(len(models) == 1, f'{case}: expected one imported model')
    model = models[0]
    triangles = 2 if args.multi else 1
    require(model['triangles'] == triangles and model['skin_size'] == [2, 2],
            f'{case}: mesh or texture was not loaded')
    if args.multi:
        require(model['skin_count'] == 2, f'{case}: wrong skin count')
        require(model['smooth_triangles'] == 2, f'{case}: wrong smooth triangle count')
        require(model['material_indices'] == [0, 1], f'{case}: wrong material indices')
    if case == 'model-scale':
        require(abs(model['bounds'][1][0]-model['bounds'][0][0]-128) < 1e-6, 'Wrong scaled width')
    if case == 'model-rotation':
        require(abs(model['bounds'][0][0]+64) < 1e-6, 'Wrong rotated bounds')
    changed = snapshots['changed']['map']
    require('"_heron_model" ".heron-brush/models/' in changed, f'{case}: missing project model')
    require(snapshots['changed']['selection'] == 1, f'{case}: model not selected')
    require(str(assets) not in changed, 'Source folder leaked into a project model reference')
    packaged = list((output/'.heron-brush/models').glob(f'*/{asset}'))
    require(len(packaged) == 1, f'{case}: expected one packaged model')
    require(packaged[0].read_bytes() == (assets/asset).read_bytes(), f'{case}: packaged bytes differ')
    if asset.endswith('.obj'):
        for name in ['paint.mtl', 'texture.png']:
            require((packaged[0].parent/name).read_bytes() == (assets/name).read_bytes(),
                    f'{case}: packaged {name} differs')
    else:
        require('"modelscale" "32"' in changed, f'{case}: wrong GLB scale')
    if property_check:
        require(property_check in changed, f'{case}: missing property')
        reopened = json.loads((output/'reopened.json').read_text())
        require(property_check in reopened['map'], f'{case}: missing property after reload')
        require(reopened['map'].count('"_heron_model"') == 1, f'{case}: wrong model count after reload')
        require(reopened['imported_models'][0]['triangles'] == triangles, f'{case}: mesh changed on reload')
        require(reopened['imported_models'][0]['skin_size'] == [2, 2], f'{case}: skin changed on reload')
        require(reopened['selection'] == 2, 'Reloaded model could not be selected with the source brush')
    print(f'PASS: {case}: packaged assets, native preview, Undo/Redo'+(', save/reload' if property_check else ''))
print(f'PASS: {len(cases)} native model import workflows. Inspect PNGs in',root)
