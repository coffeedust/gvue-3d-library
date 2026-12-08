# gVue 3D 부품 라이브러리: KiCad 모델(원본 GLB)을 Blender 로 다듬는다.
#
# 사용 (헤드리스):
#   blender -b --factory-startup --python-exit-code 1 -P refine.py -- <원본 glb 폴더> <출력 폴더> [<목록 파일>]
#
# 다듬는 내용 (모양·크기는 바꾸지 않는다 — 범위가 0.01mm 넘게 바뀌면 원본을 그대로 쓴다):
# 1. 같은 자리 꼭짓점 합치기 (STEP 면마다 따로 있던 점)
# 2. 같은 평면 위 잔 삼각형 줄이기 (평면 녹이기, 각도 0.5°)
# 3. 각도(30°) 기준 부드러운 음영 — 둥근 몸체·리드가 각져 보이지 않게
# 4. 재질 색을 실제 부품 색으로 정리 (주석·금 도금, 검은 몰드, 세라믹, 구리)
# 결과 한 줄씩 refine_report.tsv 에 쓴다: 이름, 삼각형 수(전→후), 범위 차(mm), 상태

import bpy
import bmesh
import colorsys
import math
import os
import sys

argv = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
SRC, DST = argv[0], argv[1]
ONLY = None
if len(argv) > 2:
    with open(argv[2]) as f:
        ONLY = [l.strip() for l in f if l.strip()]
os.makedirs(DST, exist_ok=True)

MERGE_DIST_M = 1e-6          # 0.001 mm
DISSOLVE_ANGLE = math.radians(0.5)
SMOOTH_ANGLE = math.radians(30.0)
BOUNDS_TOL_MM = 0.01


def srgb_to_lin(c):
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def lin_to_srgb(v):
    v = max(0.0, min(1.0, v))
    return v * 12.92 if v <= 0.0031308 else 1.055 * v ** (1 / 2.4) - 0.055


# 실제 부품 색 (sRGB) — 금속은 metallic 을 켠다 (gVue 화면은 색만 쓰지만 다른 프로그램에서도 자연스럽게)
TIN = ((0.78, 0.79, 0.81), 1.0, 0.35)
GOLD = ((0.86, 0.69, 0.30), 1.0, 0.30)
COPPER = ((0.80, 0.50, 0.32), 1.0, 0.35)
MOLD = ((0.09, 0.09, 0.10), 0.0, 0.55)


def real_color(rgb):
    """KiCad 모델 색(sRGB) → (색, metallic, roughness)"""
    h, s, v = colorsys.rgb_to_hsv(*rgb)
    hd = h * 360
    if s < 0.12 and v > 0.55:
        return TIN          # 밝은 회색 = 주석 도금 단자·리드
    if 35 <= hd <= 60 and s > 0.35 and v > 0.5:
        return GOLD         # 노란 금속 = 금 도금 핀
    if 15 <= hd < 35 and s > 0.45 and v > 0.45 and s > 0.6:
        return COPPER
    if v < 0.22 and s < 0.25:
        return MOLD         # 거의 검정 = 플라스틱 몰드
    return (rgb, 0.0, 0.5)  # 그 밖(세라믹·LED·커넥터 수지 색 등)은 그대로


def bounds_mm(objs):
    lo = [1e9] * 3
    hi = [-1e9] * 3
    for o in objs:
        for v in o.data.vertices:
            w = o.matrix_world @ v.co
            for k in range(3):
                lo[k] = min(lo[k], w[k])
                hi[k] = max(hi[k], w[k])
    return [x * 1000 for x in lo + hi]


def tri_count(objs):
    return sum(sum(len(p.vertices) - 2 for p in o.data.polygons) for o in objs)


def clear():
    for o in list(bpy.data.objects):
        bpy.data.objects.remove(o, do_unlink=True)
    for coll in (bpy.data.meshes, bpy.data.materials):
        for d in list(coll):
            if d.users == 0:
                coll.remove(d)


def refine_materials(objs):
    seen = set()
    for o in objs:
        for slot in o.material_slots:
            m = slot.material
            if m is None or m.name in seen:
                continue
            seen.add(m.name)
            bsdf = next((n for n in m.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None) if m.node_tree else None
            if bsdf is None:
                continue
            lin = bsdf.inputs["Base Color"].default_value
            rgb = tuple(lin_to_srgb(lin[i]) for i in range(3))
            col, metal, rough = real_color(rgb)
            bsdf.inputs["Base Color"].default_value = (srgb_to_lin(col[0]), srgb_to_lin(col[1]), srgb_to_lin(col[2]), 1.0)
            bsdf.inputs["Metallic"].default_value = metal
            bsdf.inputs["Roughness"].default_value = rough


def refine_mesh(o):
    bm = bmesh.new()
    bm.from_mesh(o.data)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=MERGE_DIST_M)
    # 같은 재질·같은 평면의 면만 녹인다 (경계 모양은 그대로)
    bmesh.ops.dissolve_limit(bm, angle_limit=DISSOLVE_ANGLE, use_dissolve_boundaries=False, verts=bm.verts, edges=bm.edges, delimit={"MATERIAL"})
    bmesh.ops.triangulate(bm, faces=bm.faces)
    bm.to_mesh(o.data)
    bm.free()
    o.data.update()
    # 각도 기준 부드러운 음영 (5.x: 면마다 smooth + 날카로운 모서리 표시)
    for p in o.data.polygons:
        p.use_smooth = True
    bm = bmesh.new()
    bm.from_mesh(o.data)
    for e in bm.edges:
        if len(e.link_faces) == 2:
            e.smooth = e.calc_face_angle(0.0) < SMOOTH_ANGLE
        else:
            e.smooth = False
    bm.to_mesh(o.data)
    bm.free()
    o.data.update()


def one(name):
    src = os.path.join(SRC, name + ".glb")
    dst = os.path.join(DST, name + ".glb")
    clear()
    r = bpy.ops.import_scene.gltf(filepath=src)
    if r != {"FINISHED"}:
        return (name, 0, 0, -1, "가져오기 실패")
    objs = [o for o in bpy.data.objects if o.type == "MESH"]
    if not objs:
        return (name, 0, 0, -1, "메시 없음")
    b0 = bounds_mm(objs)
    t0 = tri_count(objs)
    refine_materials(objs)
    for o in objs:
        refine_mesh(o)
    b1 = bounds_mm(objs)
    t1 = tri_count(objs)
    diff = max(abs(a - b) for a, b in zip(b0, b1))
    if diff > BOUNDS_TOL_MM:
        return (name, t0, t1, diff, "크기 바뀜")
    r = bpy.ops.export_scene.gltf(filepath=dst, export_format="GLB", export_yup=True, export_apply=True,
                                  export_normals=True, export_texcoords=False, export_materials="EXPORT",
                                  export_animations=False, export_skins=False, export_morph=False,
                                  export_cameras=False, export_lights=False)
    if r != {"FINISHED"}:
        return (name, t0, t1, diff, "내보내기 실패")
    return (name, t0, t1, diff, "ok")


names = ONLY if ONLY is not None else sorted(f[:-4] for f in os.listdir(SRC) if f.endswith(".glb"))
report_path = os.path.join(DST, "refine_report.tsv")
done = set()
if os.path.exists(report_path):
    with open(report_path) as f:
        done = {l.split("\t")[0] for l in f if l.strip()}
with open(report_path, "a") as rep:
    for i, n in enumerate(names):
        if n in done or not os.path.exists(os.path.join(SRC, n + ".glb")):
            continue
        try:
            row = one(n)
        except Exception as e:  # 한 파일 실패가 전체를 멈추지 않게
            row = (n, 0, 0, -1, "오류 " + str(e).replace("\t", " ")[:200])
        rep.write("\t".join(str(x) for x in row) + "\n")
        rep.flush()
        if i % 50 == 0:
            print(f"{i}/{len(names)} {row}", flush=True)
print("끝", flush=True)
