#!/usr/bin/env python3
"""Grid-2 mounted lights; worldspawn geometry plus one editable light entity.

Wall light mounts at Y=0, projecting toward +Y. Ceiling lights mount at Z=0,
projecting downward. The ceiling-strip thumbnail shows the underside. Requires NumPy.
Run with --editor pointing to a Heron executable supporting --mcp.
"""
import argparse
import itertools
import json
import tempfile
from pathlib import Path
import numpy as np
import camp_props_gen as c
from asset_skip import hidden_faces, FACE
from fan_gen import brush_text
import prefabs_gen

r=c.r
ROOT=Path(__file__).resolve().parent
WARM=(239,184,92)
COOL=(181,213,218)


def wall():
    outline=[(-16,-28),(-12,-32),(12,-32),(16,-28),(16,28),(12,32),(-12,32),(-16,28)]
    c.prism(outline,0,4,c.IRON)
    c.prism([(-10,-20),(-6,-24),(6,-24),(10,-20),(10,20),(6,24),(-6,24),(-10,20)],4,12,WARM)
    for x0,x1 in [(-14,-10),(10,14)]:
        c.box(x0,4,-24,x1,14,24,c.RUST)
    for z0,z1 in [(-28,-24),(24,28)]:
        c.box(-10,4,z0,10,14,z1,c.IRON)
    for z0,z1 in [(-16,-12),(-2,2),(12,16)]:
        c.box(-10,12,z0,10,16,z1,c.IRON)


def strip():
    c.box(-48,-16,-4,48,16,0,c.IRON)
    for x0,x1 in [(-48,-40),(40,48)]:
        c.box(x0,-16,-16,x1,16,-4,c.RUST)
    for y0,y1 in [(-16,-12),(12,16)]:
        c.box(-40,y0,-12,40,y1,-4,c.IRON)
    c.box(-40,-2,-14,40,2,-4,c.DARK)
    for y0,y1 in [(-10,-2),(2,10)]:
        c.box(-38,y0,-12,38,y1,-4,COOL)
    for x0,x1 in [(-28,-24),(24,28)]:
        for y0,y1 in [(-12,-2),(2,12)]:
            c.box(x0,y0,-16,x1,y1,-12,c.IRON)


def pendant():
    c.tiers([(-4,12,8),(0,12,8)],c.IRON)
    # Short suspension, a service collar and a faceted rounded housing.
    c.tiers([(-20,4,2),(-4,4,2)],c.DARK)
    c.tiers([(-28,8,4),(-20,8,4)],c.RUST)
    c.tiers([(-48,32,16),(-44,32,16),(-36,28,14),(-28,16,8)],(103,112,108))
    outer=c.octagon(32,16);inner=c.octagon(24,12)
    for i in range(8):
        j=(i+1)%8
        r.hull([(x,y,z) for x,y in [outer[i],outer[j],inner[j],inner[i]] for z in (-56,-48)],c.DARK)
    c.tiers([(-60,28,14),(-56,28,14)],WARM)
    c.box(-28,-2,-64,28,2,-60,c.IRON)
    for y0,y1 in [(-28,-2),(2,28)]:
        c.box(-2,y0,-64,2,y1,-60,c.IRON)


MODELS=[('outpost_wall_light',wall,[-16,0,-32],[16,16,32],[0,24,0],WARM,'Y=0, light faces +Y'),
        ('outpost_ceiling_strip',strip,[-48,-16,-16],[48,16,0],[0,0,-24],COOL,'Z=0, light faces -Z'),
        ('outpost_pendant_light',pendant,[-32,-32,-64],[32,32,0],[0,0,-72],WARM,'Z=0, light faces -Z')]


def source(index, origin, color):
    lines=['// Format: Standard','// heron_brush format 1','{','"classname" "worldspawn"']
    for i in range(len(r.BRUSHES)):
        lines.append(f'// heron_brush id {0xcb00000000000000+index*256+i+1:016x}')
        lines.append(brush_text(i,'__TB_empty'))
    lines+=['}','{','"classname" "light"',
            '"origin" "'+' '.join(map(str,origin))+'"',
            '"_color" "'+' '.join(f'{v/255:.6f}' for v in color)+'"',
            '"light_color" "'+' '.join(map(str,color))+'"',
            '"light" "160"','"light_energy" "1.2"','"omni_range" "5"',
            '"shadow_enabled" "1"','}']
    return '\n'.join(lines)+'\n'


def finish(text, brushes, colors):
    hidden=set(hidden_faces(brushes))
    lines=text.splitlines();bid=None;face=0;index=-1
    for i,line in enumerate(lines):
        if line.startswith('// heron_brush id '):
            bid=str(int(line.split()[-1],16));face=0;index+=1
        match=FACE.match(line)
        if match:
            if (bid,face) in hidden: lines[i]=match[1]+'skip'+match[3]
            else:
                glow=colors[index] in (WARM,COOL)
                lines[i]+=f' // heron_brush pbr {35 if glow else 75} {0 if glow else 65} {180 if glow else 0}'
            face+=1
    return '\n'.join(lines)+'\n',hidden


def build(editor):
    prefabs_gen.BIN=editor;ed=prefabs_gen.Editor();report=[]
    try:
        for index,(name,generate,lo,hi,origin,color,mount) in enumerate(MODELS):
            r.BRUSHES.clear();r.SOLIDS.clear();generate()
            solids=list(r.SOLIDS);colors=[col for _,col in solids]
            path=ROOT/(name+'.map');text=source(index,origin,color);path.write_text(text)
            ed.call('open_map',path=str(path));brushes=c.describe(ed)
            assert len(brushes)==len(solids)
            vertices=np.array([v for b in brushes for f in b['faces'] for v in f['vertices']])
            assert np.allclose(vertices/2,np.round(vertices/2),atol=1e-7,rtol=0)
            assert np.allclose(vertices.min(axis=0),lo) and np.allclose(vertices.max(axis=0),hi)
            assert np.allclose(np.array([lo,hi])/16,np.round(np.array([lo,hi])/16))
            for a,b in itertools.combinations(brushes,2):
                assert not c.solid_overlap(a,b),(name,'overlap',a['id'],b['id'])
            for brush in brushes:
                assert not all(np.dot(np.array(origin)-f['vertices'][0],f['normal']) <= 1e-6 for f in brush['faces']),(name,'light buried in geometry')
            text,hidden=finish(text,brushes,colors);path.write_text(text)
            ed.call('open_map',path=str(path));final=c.describe(ed)
            ed.call('select',what='all')
            lights=[n for n in json.loads(ed.call('describe_selection'))['entities'] if n['classname']=='light']
            assert len(lights)==1 and np.allclose(lights[0]['origin'],origin),(name,'light entity')
            assert any((f.get('surface_material') or {}).get('emission',0)>0 for b in final for f in b['faces']),(name,'emissive surface')
            assert not hidden_faces(final)
            skipped={(b['id'],f.get('source_face',f['face'])) for b in final for f in b['faces'] if f['material']=='skip'}
            assert skipped==hidden
            # Rotate ceiling fixtures for their thumbnail only; mount geometry is unchanged.
            if name=='outpost_ceiling_strip':
                r.BRUSHES.clear();r.SOLIDS.clear()
                for points,col in solids: r.hull([(x,-y,-z) for x,y,z in points],col)
                with tempfile.TemporaryDirectory(prefix='heron-light-preview-') as tmp:
                    preview=Path(tmp)/'preview.map';preview.write_text(source(index,[0,0,0],color))
                    ed.call('open_map',path=str(preview))
                    ed.call('render_preview',path=str(ROOT/(name+'.png')),size=640)
            else: ed.call('render_preview',path=str(ROOT/(name+'.png')),size=640)
            row=dict(asset=name,brushes=len(brushes),vertex_grid=2,placement_grid=16,
                     bounds=[lo,hi],mount=mount,light_origin=origin,light_entities=1,
                     overlapping_pairs=0,hidden_faces=len(hidden))
            report.append(row);print(json.dumps(row),flush=True)
    finally: ed.close()
    (ROOT/'outpost_lights.validation.json').write_text(json.dumps(report,indent=2)+'\n')


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('--editor',required=True)
    build(parser.parse_args().editor)
