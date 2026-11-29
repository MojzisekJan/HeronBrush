#!/usr/bin/env python3
"""Build grid-2 industrial outpost props and verify them through Heron's map reader.

Usage: python3 assets/camp_props_gen.py --editor /path/to/heron-brush
Requires NumPy for the existing hidden-face checker. No map rescaling is applied.
"""
import argparse
import itertools
import json
from pathlib import Path

import numpy as np
import redesign_gen as r
from fan_gen import brush_text
from asset_skip import hidden_faces, FACE
import prefabs_gen

ROOT = Path(__file__).resolve().parent
IRON = (74, 82, 86)
OLIVE = (106, 113, 78)
WOOD = (133, 104, 77)
WOOD_DARK = (111, 86, 65)
DARK = (44, 49, 53)
RUST = (151, 82, 57)
WARNING = (205, 165, 76)
LAMP = (238, 190, 103)
STONE = (133, 132, 119)


def box(x0, y0, z0, x1, y1, z1, color):
    r.box(x0, y0, z0, x1, y1, z1, color)


def prism(polygon, y0, y1, color):
    r.prism(polygon, y0, y1, color)


def octagon(radius, cut):
    return [(-radius,-cut),(-cut,-radius),(cut,-radius),(radius,-cut),
            (radius,cut),(cut,radius),(-cut,radius),(-radius,cut)]


def tiers(rings, color):
    r.hull([(x,y,z) for z,radius,cut in rings for x,y in octagon(radius,cut)],color)


def picnic_table():
    # Splayed trestles are split at the seat bearer to avoid hidden intersections.
    for x in (-32,32):
        for side in (-1,1):
            for z0,z1 in [(0,16),(20,40)]:
                r.hull([(xx,side*y,z) for xx in (x-4,x+4)
                        for z in (z0,z1) for y in (28-z/2,20-z/2)],IRON)
        box(x-4,-32,16,x+4,32,20,IRON)
    for y0,y1,color in [(-16,-6,WOOD),(-4,4,WOOD_DARK),(6,16,WOOD)]:
        r.hull([(x,y,z) for z,inset in [(40,0),(44,0),(48,2)]
                for x in (-48+inset,48-inset) for y in (y0+inset,y1-inset)],color)
    for y0,y1 in [(-32,-20),(20,32)]:
        for x0,x1,color in [(-48,-36,WOOD),(-36,-28,IRON),(-28,28,WOOD_DARK),(28,36,IRON),(36,48,WOOD)]:
            box(x0,y0,20,x1,y1,24,color)


def supply_case():
    # Reinforced ammunition case, with separate straps and recessed paint panel.
    r.hull([(x,y,z) for z,rx,ry in [(0,28,10),(4,32,12),(32,32,12)]
            for x,y in itertools.product((-rx,rx),(-ry,ry))],OLIVE)
    for x0,x1,color in [(-32,-24,IRON),(-24,24,OLIVE),(24,32,IRON)]:
        r.hull([(x,y,z) for x in (x0,x1)
                for y,z in [(-16,32),(16,32),(16,36),(12,40),(-12,40),(-16,36)]],color)
    for x in (-24,24):
        box(x-4,-16,4,x+4,-12,24,IRON)
        box(x-4,-16,24,x+4,-12,32,RUST)
    box(-8,-14,12,8,-12,20,WARNING)
    for x0,x1 in [(-12,-8),(8,12)]:
        box(x0,-2,40,x1,2,44,DARK)
    box(-12,-2,44,12,2,48,DARK)


def trail_sign():
    tiers([(0,16,8),(4,16,8),(8,12,6)],STONE)
    box(-4,4,8,4,8,96,IRON)
    prism([(-32,68),(-28,64),(28,64),(32,68),(32,92),(28,96),(-28,96),(-32,92)],-4,4,RUST)
    prism([(-32,48),(-24,40),(32,40),(32,56),(-24,56)],-4,4,OLIVE)
    prism([(-14,68),(14,68),(0,92)],-6,-4,WARNING)
    box(-2,-8,78,2,-6,86,DARK)
    box(-2,-8,72,2,-6,74,DARK)
    box(-8,-6,46,20,-4,50,WARNING)


def lantern():
    # Four protective cage bars leave the warm core readable in dark environments.
    tiers([(0,12,8),(4,16,8),(8,16,8)],IRON)
    tiers([(8,10,6),(36,10,6)],LAMP)
    for x0,x1 in [(-14,-10),(10,14)]:
        box(x0,-2,8,x1,2,36,IRON)
    for y0,y1 in [(-14,-10),(10,14)]:
        box(-2,y0,8,2,y1,36,IRON)
    tiers([(36,16,8),(40,16,8),(48,8,4)],RUST)
    outer=[(-12,44),(-12,56),(-4,64),(4,64),(12,56),(12,44)]
    inner=[(-8,48),(-8,54),(-2,60),(2,60),(8,54),(8,48)]
    for i in range(5):
        prism([outer[i],outer[i+1],inner[i+1],inner[i]],-2,2,DARK)


MODELS = [('camp_picnic_table',picnic_table,(96,64,48)),
          ('camp_supply_case',supply_case,(64,32,48)),
          ('camp_trail_sign',trail_sign,(64,32,96)),
          ('camp_lantern',lantern,(32,32,64))]


def solid_overlap(a, b):
    """Separating-axis test on reconstructed convex geometry, not just bounds."""
    av=np.array([v for f in a['faces'] for v in f['vertices']])
    bv=np.array([v for f in b['faces'] for v in f['vertices']])
    if np.any(av.max(axis=0) <= bv.min(axis=0)+1e-6) or np.any(bv.max(axis=0) <= av.min(axis=0)+1e-6):
        return False
    def edges(brush):
        return [np.array(q)-p for f in brush['faces']
                for p,q in zip(f['vertices'],f['vertices'][1:]+f['vertices'][:1])]
    axes=[np.array(f['normal']) for f in a['faces']+b['faces']]
    axes.extend(np.cross(x,y) for x in edges(a) for y in edges(b))
    for n in axes:
        length=np.linalg.norm(n)
        if length < 1e-9: continue
        n=n/length; ap=av@n; bp=bv@n
        if ap.max() <= bp.min()+1e-6 or bp.max() <= ap.min()+1e-6:
            return False
    return True


def describe(ed):
    return [json.loads(ed.call('describe_brush',brush=b['id']))
            for b in json.loads(ed.call('list_brushes'))]


def build(editor):
    prefabs_gen.BIN=editor
    ed=prefabs_gen.Editor()
    report=[]
    try:
        for index,(name,generate,dimensions) in enumerate(MODELS):
            r.BRUSHES.clear();r.SOLIDS.clear();generate()
            # Face the library camera, retaining integer coordinates and winding.
            solids=list(r.SOLIDS);r.BRUSHES.clear();r.SOLIDS.clear()
            for points,color in solids:
                r.hull([(x,-y,z) for x,y,z in points],color)
            path=ROOT/(name+'.map')
            text=['// Format: Standard','// heron_brush format 1','{','"classname" "worldspawn"']
            for i in range(len(r.BRUSHES)):
                text.append(f'// heron_brush id {0xca00000000000000+index*256+i+1:016x}')
                text.append(brush_text(i,'__TB_empty'))
            path.write_text('\n'.join(text+['}'])+'\n')
            ed.call('open_map',path=str(path))
            brushes=describe(ed)
            assert len(brushes)==len(r.BRUSHES),name
            vertices=np.array([v for b in brushes for f in b['faces'] for v in f['vertices']])
            assert np.max(np.abs(vertices/2-np.round(vertices/2))) < 1e-6,(name,'off grid')
            lo=vertices.min(axis=0);hi=vertices.max(axis=0)
            assert np.allclose(hi-lo,dimensions),(name,hi-lo)
            assert np.allclose(np.array([lo,hi])/16, np.round(np.array([lo,hi])/16)),(name,'placement bounds')
            assert np.allclose(lo,(-dimensions[0]/2,-dimensions[1]/2,0)),(name,lo)
            for a,b in itertools.combinations(brushes,2):
                assert not solid_overlap(a,b),(name,'overlap',a['id'],b['id'])
            hidden=set(hidden_faces(brushes))
            lines=path.read_text().splitlines();bid=None;face=0
            for i,line in enumerate(lines):
                if line.startswith('// heron_brush id '):
                    bid=str(int(line.split()[-1],16));face=0
                match=FACE.match(line)
                if match:
                    if (bid,face) in hidden: lines[i]=match[1]+'skip'+match[3]
                    else: lines[i]+=' // heron_brush pbr 80 0 0'
                    face+=1
            path.write_text('\n'.join(lines)+'\n')
            ed.call('open_map',path=str(path)); final=describe(ed)
            assert not hidden_faces(final),(name,'unmarked hidden faces')
            skipped={(b['id'],f.get('source_face',f['face'])) for b in final for f in b['faces'] if f['material']=='skip'}
            assert skipped==hidden,(name,'skip mismatch')
            ed.call('render_preview',path=str(ROOT/(name+'.png')),size=640)
            item=dict(asset=name,brushes=len(brushes),dimensions=list(dimensions),vertex_grid=2,
                      placement_grid=16,origin='XY center, Z ground',overlapping_pairs=0,hidden_faces=len(hidden))
            report.append(item);print(json.dumps(item),flush=True)
    finally:
        ed.close()
    (ROOT/'camp_props.validation.json').write_text(json.dumps(report,indent=2)+'\n')


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--editor',required=True)
    build(parser.parse_args().editor)
