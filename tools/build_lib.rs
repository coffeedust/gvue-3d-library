//! gVue 3D 부품 라이브러리를 만드는 개발 도구 (앱에 들어가지 않는다).
//!
//! 원본: KiCad 라이브러리(CC-BY-SA 4.0, 설계 예외 조항) — 풋프린트 zip 과 3D 모델 STEP.
//!
//! ```text
//! build_lib scan   <kicad-footprints.zip> <raw.json> [라이브러리 이름…]   풋프린트 패드·모델 참조 모으기
//! build_lib fetch  <raw.json> <step 폴더>                                 STEP 받기 (gitlab, 이미 있으면 건너뜀)
//! build_lib export <raw.json> <wrl 폴더> <step 폴더> <원본 glb 폴더>      WRL(없으면 STEP) → 풋프린트 좌표 GLB
//!                                                                          (+ 패드 위 검사, 파일 머리로 라이선스 판정)
//! build_lib pack   <raw.json> <다듬은 glb 폴더> <원본 glb 폴더> <wrl 폴더> <step 폴더> <문서 폴더> <출력 폴더> [앱에 넣을 라이브러리…]
//!                  → <출력>/server (전체 + GPL 원본 + 도구), <출력>/app (앱에 넣을 CC-BY-SA 모델 + 압축 색인)
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use gvue_lib3d::glb::{self, Part};
use gvue_lib3d::index::{self, IFootprint, IModel, IPad, Index};
use kicad_parser::Sexpr;
use serde::{Deserialize, Serialize};
use sha2::Digest;

/// KiCad 라이브러리 판 (풋프린트·3D 모델 저장소 태그)
const KICAD_TAG: &str = "9.0.0";
const PACKAGES3D_URL: &str = "https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw";

/// 풋프린트 하나 + 모델 참조 (scan 결과)
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RawFp {
    lib: String,
    name: String,
    pads: Vec<IPad>,
    /// 모델 경로 ("Resistor_SMD.3dshapes/R_0603_1608Metric") — 확장자 없이
    model: String,
    offset: [f64; 3],
    scale: [f64; 3],
    rotate: [f64; 3],
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = match a.get(1).map(String::as_str) {
        Some("scan") if a.len() >= 4 => scan(Path::new(&a[2]), Path::new(&a[3]), &a[4..]),
        Some("fetch") if a.len() >= 4 => fetch(Path::new(&a[2]), Path::new(&a[3])),
        Some("export") if a.len() >= 6 => export(Path::new(&a[2]), Path::new(&a[3]), Path::new(&a[4]), Path::new(&a[5])),
        Some("pack") if a.len() >= 9 => {
            let p = |i: usize| PathBuf::from(&a[i]);
            pack(&Pack { raw: p(2), refined: p(3), original: p(4), wrl: p(5), step: p(6), docs: p(7), out: p(8) }, &a[9..])
        }
        _ => Err("사용법은 파일 머리 설명을 보세요".into()),
    };
    if let Err(e) = r {
        eprintln!("오류: {e}");
        std::process::exit(1);
    }
}

fn list<'a>(s: &'a Sexpr) -> &'a [Sexpr] {
    match s {
        Sexpr::List(v) => v,
        _ => &[],
    }
}

fn head(s: &Sexpr) -> &str {
    match list(s).first() {
        Some(Sexpr::Atom(t)) => t,
        _ => "",
    }
}

fn text(s: &Sexpr) -> Option<String> {
    match s {
        Sexpr::Atom(t) | Sexpr::Str(t) => Some(t.clone()),
        _ => None,
    }
}

fn child<'a>(s: &'a Sexpr, tag: &str) -> Option<&'a Sexpr> {
    list(s).iter().find(|c| head(c) == tag)
}

/// (tag (xyz a b c)) → [a, b, c]
fn xyz(s: &Sexpr, tag: &str, default: f64) -> [f64; 3] {
    let Some(c) = child(s, tag).and_then(|c| child(c, "xyz")) else { return [default; 3] };
    let v: Vec<f64> = list(c)[1..].iter().filter_map(|x| text(x)?.parse().ok()).collect();
    if v.len() == 3 { [v[0], v[1], v[2]] } else { [default; 3] }
}

/// 풋프린트 파일 하나 → RawFp (모델이 없으면 None)
fn read_fp(lib: &str, src: &str) -> Option<RawFp> {
    let root = kicad_parser::parse_sexpr(src).ok()?;
    let name = list(&root).get(1).and_then(text)?;
    let model = list(&root).iter().find(|c| head(c) == "model")?;
    let path = list(model).get(1).and_then(text)?;
    // "${KICAD9_3DMODEL_DIR}/Lib.3dshapes/Name.wrl" → "Lib.3dshapes/Name"
    let rel = path.rsplit_once("3DMODEL_DIR}/").map_or(path.as_str(), |(_, r)| r);
    let rel = rel.rsplit_once('.').map_or(rel, |(s, _)| s).to_string();
    if !rel.contains(".3dshapes/") {
        return None;
    }
    let pads: Vec<IPad> = list(&root).iter().filter(|c| head(c) == "pad").filter_map(read_pad).collect();
    if pads.is_empty() {
        return None;
    }
    Some(RawFp { lib: lib.to_string(), name, pads, model: rel, offset: xyz(model, "offset", 0.0), scale: xyz(model, "scale", 1.0), rotate: xyz(model, "rotate", 0.0) })
}

/// (pad "1" smd roundrect (at x y [각도]) (size w h) …) → IPad (무도금 구멍·이름 없는 패드는 None)
fn read_pad(p: &Sexpr) -> Option<IPad> {
    let v = list(p);
    let n = v.get(1).and_then(text)?;
    let kind = v.get(2).and_then(text)?;
    let shape = v.get(3).and_then(text).unwrap_or_default();
    if kind == "np_thru_hole" || n.is_empty() {
        return None;
    }
    let num = |c: &Sexpr| -> Vec<f64> { list(c)[1..].iter().filter_map(|x| text(x)?.parse().ok()).collect() };
    let at = num(child(p, "at")?);
    let size = num(child(p, "size")?);
    if at.len() < 2 || size.len() < 2 {
        return None;
    }
    let (w, h) = index::axis_size(size[0], size[1], at.get(2).copied().unwrap_or(0.0));
    Some(IPad { n, x: at[0], y: -at[1], w, h, round: shape == "circle", tht: kind == "thru_hole" })
}

fn scan(zip_path: &Path, out: &Path, libs: &[String]) -> Result<(), String> {
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut fps = Vec::new();
    let mut skipped = 0;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| e.to_string())?;
        let name = e.name().to_string();
        let Some((dir, file)) = name.rsplit_once('/') else { continue };
        if !file.ends_with(".kicad_mod") {
            continue;
        }
        let lib = dir.rsplit('/').next().unwrap_or("").trim_end_matches(".pretty").to_string();
        if !libs.is_empty() && !libs.contains(&lib) {
            continue;
        }
        let mut s = String::new();
        if e.read_to_string(&mut s).is_err() {
            continue;
        }
        match read_fp(&lib, &s) {
            Some(fp) => fps.push(fp),
            None => skipped += 1,
        }
    }
    let models: BTreeSet<&str> = fps.iter().map(|f| f.model.as_str()).collect();
    eprintln!("풋프린트 {} (모델 없음·읽기 실패 {skipped}), 서로 다른 모델 {}", fps.len(), models.len());
    std::fs::write(out, serde_json::to_string(&fps).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn load_raw(p: &Path) -> Result<Vec<RawFp>, String> {
    serde_json::from_str(&std::fs::read_to_string(p).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// 모델 경로 → 파일 이름 (라이브러리 이름을 앞에: "Resistor_SMD__R_0603_1608Metric")
fn key(model: &str) -> String {
    model.replace(".3dshapes/", "__")
}

fn fetch(raw: &Path, dir: &Path) -> Result<(), String> {
    let fps = load_raw(raw)?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let models: BTreeSet<&str> = fps.iter().map(|f| f.model.as_str()).collect();
    let (mut got, mut missing) = (0, 0);
    for (i, m) in models.iter().enumerate() {
        let out = dir.join(format!("{}.step", key(m)));
        if out.exists() {
            continue;
        }
        let url = format!("{PACKAGES3D_URL}/{KICAD_TAG}/{}.step", m.replace(' ', "%20"));
        let st = std::process::Command::new("curl").args(["-sfL", "--retry", "3", "-o"]).arg(&out).arg(&url).status().map_err(|e| e.to_string())?;
        if st.success() {
            got += 1;
        } else {
            missing += 1;
            let _ = std::fs::remove_file(&out);
            eprintln!("없음: {m}");
        }
        if i % 100 == 0 {
            eprintln!("{i}/{} 받음 {got}, 없음 {missing}", models.len());
        }
    }
    eprintln!("받음 {got}, 없음 {missing}");
    Ok(())
}

type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}
fn rot(axis: usize, d: f64) -> M3 {
    let (s, c) = d.to_radians().sin_cos();
    match axis {
        0 => [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
        1 => [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
        _ => [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
    }
}

/// KiCad 3D 보기의 모델 배치: v' = T(offset) · Rz(−rz) · Ry(−ry) · Rx(−rx) · S · v (mm)
fn kicad_xform(fp: &RawFp) -> impl Fn([f64; 3]) -> [f64; 3] + '_ {
    let r = mul(&rot(2, -fp.rotate[2]), &mul(&rot(1, -fp.rotate[1]), &rot(0, -fp.rotate[0])));
    move |v: [f64; 3]| {
        let s = [v[0] * fp.scale[0], v[1] * fp.scale[1], v[2] * fp.scale[2]];
        let p: [f64; 3] = std::array::from_fn(|i| r[i][0] * s[0] + r[i][1] * s[1] + r[i][2] * s[2]);
        [p[0] + fp.offset[0], p[1] + fp.offset[1], p[2] + fp.offset[2]]
    }
}

/// STEP → 색별 삼각형 묶음 (모델 좌표, mm)
fn step_parts(path: &Path) -> Result<Vec<Part>, String> {
    let parsed = step_parser::StepParser::parse(path).map_err(|e| e.to_string())?;
    let to_rgb = |c: [f32; 4]| [0, 1, 2].map(|i| (c[i].clamp(0.0, 1.0) * 255.0).round() as u8);
    let mut by_color: BTreeMap<[u8; 3], Part> = BTreeMap::new();
    for m in &parsed.meshes {
        for f in &m.faces {
            let pts = f.mesh_points();
            let color = f.color.or(m.color).map_or([0xB3; 3], to_rgb);
            let e = by_color.entry(color).or_insert_with(|| Part { color, ..Default::default() });
            for t in &f.triangles {
                let ix = [t.v0, t.v1, t.v2];
                if ix.iter().all(|&i| (i as usize) < pts.len()) {
                    for i in ix {
                        let p = pts[i as usize];
                        e.positions.push([p.x, p.y, p.z]);
                    }
                }
            }
        }
    }
    Ok(by_color.into_values().filter(|p| p.positions.len() >= 3).collect())
}

/// KiCad VRML 의 길이 단위 (1 = 0.1인치)
const WRL_UNIT_MM: f64 = 2.54;

/// KiCad VRML(.wrl, kicad StepUp 형식) → 재질별 삼각형 묶음 (모델 좌표, mm).
/// `Shape { appearance … material DEF 이름 Material { diffuseColor r g b … } | USE 이름 …
///  geometry IndexedFaceSet { coord Coordinate { point [ … ] } coordIndex [ … ] } }` 만 읽는다.
fn wrl_parts(path: &Path) -> Result<Vec<Part>, String> {
    let t = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let nums = |s: &str| -> Vec<f64> { s.split(|c: char| c.is_whitespace() || c == ',').filter_map(|x| x.parse().ok()).collect() };
    let mut mats: BTreeMap<String, [u8; 3]> = BTreeMap::new();
    let mut by_mat: BTreeMap<String, Part> = BTreeMap::new();
    for shape in t.split("Shape {").skip(1) {
        // 재질
        let (mname, color) = if let Some(i) = shape.find("material DEF ") {
            let rest = &shape[i + 13..];
            let name = rest.split_whitespace().next().unwrap_or("").to_string();
            let c = rest.find("diffuseColor").map(|j| nums(rest[j + 12..].lines().next().unwrap_or(""))).unwrap_or_default();
            let rgb = if c.len() >= 3 { [0, 1, 2].map(|k| (c[k].clamp(0.0, 1.0) * 255.0).round() as u8) } else { [0xB3; 3] };
            mats.insert(name.clone(), rgb);
            (name, rgb)
        } else if let Some(i) = shape.find("material USE ") {
            let name = shape[i + 13..].split_whitespace().next().unwrap_or("").to_string();
            let rgb = mats.get(&name).copied().unwrap_or([0xB3; 3]);
            (name, rgb)
        } else {
            (String::new(), [0xB3; 3])
        };
        let (Some(pi), Some(ci)) = (shape.find("point ["), shape.find("coordIndex [")) else { continue };
        let pe = shape[pi..].find(']').map(|e| pi + e).ok_or("point 끝이 없습니다")?;
        let ce = shape[ci..].find(']').map(|e| ci + e).ok_or("coordIndex 끝이 없습니다")?;
        let pv = nums(&shape[pi + 7..pe]);
        let pts: Vec<[f64; 3]> = pv.chunks_exact(3).map(|c| [c[0] * WRL_UNIT_MM, c[1] * WRL_UNIT_MM, c[2] * WRL_UNIT_MM]).collect();
        let idx: Vec<i64> = shape[ci + 12..ce].split(|c: char| c.is_whitespace() || c == ',').filter_map(|x| x.parse().ok()).collect();
        let e = by_mat.entry(format!("{mname}#{color:?}")).or_insert_with(|| Part { color, material: mname.clone(), ..Default::default() });
        // 다각형(−1 로 끝남)을 부채꼴로 삼각형
        for poly in idx.split(|&i| i < 0) {
            if poly.len() < 3 || poly.iter().any(|&i| i as usize >= pts.len()) {
                continue;
            }
            for k in 1..poly.len() - 1 {
                for i in [poly[0], poly[k], poly[k + 1]] {
                    e.positions.push(pts[i as usize]);
                }
            }
        }
    }
    Ok(by_mat.into_values().filter(|p| p.positions.len() >= 3).collect())
}

/// 파일 앞 4KB 로 라이선스 판정
fn is_step(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("step"))
}

fn file_license(path: &Path) -> Option<&'static str> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 4096];
    let n = f.read(&mut buf).ok()?;
    index::license_of(&String::from_utf8_lossy(&buf[..n]))
}

/// 모델이 패드 위에 놓였는가 — 모델 xy 범위가 패드 중심 범위의 90% 이상을 덮는가
fn covers_pads(b: &[f64; 6], pads: &[IPad]) -> bool {
    let inside = pads.iter().filter(|p| p.x >= b[0] - 0.3 && p.x <= b[3] + 0.3 && p.y >= b[1] - 0.3 && p.y <= b[4] + 0.3).count();
    inside * 10 >= pads.len() * 9
}

fn export(raw: &Path, wrl_dir: &Path, step_dir: &Path, out_dir: &Path) -> Result<(), String> {
    let fps = load_raw(raw)?;
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    // 모델마다 처음 쓰는 풋프린트의 변환으로 한 번만 만든다 (같은 모델에 다른 변환이면 이름을 나눈다)
    let mut done: BTreeMap<String, String> = BTreeMap::new();
    let mut licenses: BTreeMap<String, String> = BTreeMap::new();
    let (mut ok, mut bad, mut fail, mut unknown) = (0, 0, 0, 0);
    let mut report = Vec::new();
    // STEP 이 더 필요한 모델 (받기 목록: 주소 \t 저장 경로)
    let mut need_step: Vec<String> = Vec::new();
    for fp in &fps {
        let k = glb_key(fp);
        if done.contains_key(&k) {
            continue;
        }
        let wrl = wrl_dir.join(format!("{}.wrl", key(&fp.model)));
        let step = step_dir.join(format!("{}.step", key(&fp.model)));
        // WRL 을 쓰되, Transform 이 있는 WRL(제 읽기가 변환을 적용하지 않는다)이나 라이선스 문구가 없는 WRL 은 STEP 으로
        let wrl_ok = wrl.exists() && file_license(&wrl).is_some() && !std::fs::read_to_string(&wrl).is_ok_and(|t| t.contains("Transform"));
        let (src, parts) = if wrl_ok {
            (wrl.clone(), wrl_parts(&wrl))
        } else if step.exists() {
            (step.clone(), step_parts(&step))
        } else {
            need_step.push(format!("{PACKAGES3D_URL}/{KICAD_TAG}/{}.step\t{}", fp.model.replace(' ', "%20"), step.display()));
            done.insert(k, "need-step".into());
            continue;
        };
        // 파일에 따로 적힌 라이선스가 없으면 저장소 전체 라이선스(CC-BY-SA 4.0 + KiCad 예외)를 따른다
        let Some(lic) = file_license(&src).or_else(|| is_step(&src).then_some(index::LICENSE_CC_BY_SA)) else {
            unknown += 1;
            report.push(format!("라이선스 모름\t{}", fp.model));
            done.insert(k, "license".into());
            continue;
        };
        let parts = match parts {
            Ok(p) if !p.is_empty() => p,
            _ => {
                fail += 1;
                report.push(format!("읽기 실패\t{}", fp.model));
                done.insert(k, "fail".into());
                continue;
            }
        };
        let xf = kicad_xform(fp);
        let parts: Vec<Part> = parts.into_iter().map(|p| Part { positions: p.positions.into_iter().map(&xf).collect(), ..p }).collect();
        let b = glb::bounds(&parts);
        if !covers_pads(&b, &fp.pads) {
            bad += 1;
            report.push(format!("패드 밖\t{}\t{}:{}\t{:?}", fp.model, fp.lib, fp.name, b));
        }
        std::fs::write(out_dir.join(format!("{k}.glb")), glb::write(&parts, &k)).map_err(|e| e.to_string())?;
        licenses.insert(k.clone(), lic.to_string());
        ok += 1;
        done.insert(k, "ok".into());
        if ok % 500 == 0 {
            eprintln!("{ok} 만듦");
        }
    }
    std::fs::write(out_dir.join("_export_report.tsv"), report.join("\n")).map_err(|e| e.to_string())?;
    std::fs::write(out_dir.join("_licenses.json"), serde_json::to_string(&licenses).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    need_step.sort();
    need_step.dedup();
    std::fs::write(out_dir.join("_need_step.txt"), need_step.join("\n")).map_err(|e| e.to_string())?;
    eprintln!("만듦 {ok}, 패드 밖 {bad}, 읽기 실패 {fail}, 라이선스 모름 {unknown}, STEP 필요 {}", need_step.len());
    Ok(())
}

/// GLB 이름: 모델 이름 + (변환이 있으면) 변환 표시
fn glb_key(fp: &RawFp) -> String {
    let ident = fp.offset == [0.0; 3] && fp.scale == [1.0; 3] && fp.rotate == [0.0; 3];
    if ident {
        key(&fp.model)
    } else {
        let h = format!("{:?}{:?}{:?}", fp.offset, fp.scale, fp.rotate);
        let d = sha2::Sha256::digest(h.as_bytes());
        format!("{}__x{:02x}{:02x}{:02x}", key(&fp.model), d[0], d[1], d[2])
    }
}

/// 다듬은 GLB 크기가 원본과 같은가 (0.02mm 안)
fn same_bounds(a: &[f64; 6], b: &[f64; 6]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.02)
}

/// pack 단계 입력·출력 폴더
struct Pack {
    raw: PathBuf,
    refined: PathBuf,
    original: PathBuf,
    wrl: PathBuf,
    step: PathBuf,
    docs: PathBuf,
    out: PathBuf,
}

fn io<T>(r: std::io::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// 문서(README·라이선스)와 도구 스크립트를 출력 폴더에 둔다
fn copy_docs(docs: &Path, dir: &Path, with_tools: bool) -> Result<(), String> {
    for (from, to) in [("README.md", "README.md"), ("KiCad-LICENSE.md", "LICENSE-CC-BY-SA-4.0-KiCad.md"), ("GPL-3.0.txt", "LICENSE-GPL-3.0.txt")] {
        io(std::fs::copy(docs.join(from), dir.join(to)))?;
    }
    if with_tools {
        let tools = dir.join("tools");
        io(std::fs::create_dir_all(&tools))?;
        io(std::fs::copy(file!(), tools.join("build_lib.rs")).or_else(|_| std::fs::copy(docs.join("build_lib.rs"), tools.join("build_lib.rs"))))?;
        io(std::fs::copy(docs.join("refine.py"), tools.join("refine.py")))?;
    }
    Ok(())
}

/// 앱에 넣는 모델 한 개의 최대 크기 — 큰 모델(긴 핀 헤더·큰 인덕터 등)은 서버에서 받는다
const BUNDLE_MAX_BYTES: u64 = 120 * 1024;

fn pack(pk: &Pack, bundle_libs: &[String]) -> Result<(), String> {
    let fps = load_raw(&pk.raw)?;
    let server = pk.out.join("server");
    let app = pk.out.join("app");
    for d in [server.join("models"), server.join("sources"), app.join("models")] {
        io(std::fs::create_dir_all(d))?;
    }
    let licenses: BTreeMap<String, String> = std::fs::read_to_string(pk.original.join("_licenses.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut models: BTreeMap<String, IModel> = BTreeMap::new();
    let mut footprints = Vec::new();
    let mut rejected = Vec::new();
    let mut sources = Vec::new();
    for fp in &fps {
        let k = glb_key(fp);
        let in_bundle = bundle_libs.contains(&fp.lib);
        if let Some(m) = models.get_mut(&k) {
            m.bundled |= in_bundle && m.license == index::LICENSE_CC_BY_SA && m.size <= BUNDLE_MAX_BYTES;
        } else {
            let Some(lic) = licenses.get(&k) else { continue };
            let (rp, op) = (pk.refined.join(format!("{k}.glb")), pk.original.join(format!("{k}.glb")));
            let (Ok(rd), Ok(od)) = (std::fs::read(&rp), std::fs::read(&op)) else { continue };
            let (Ok(r), Ok(o)) = (glb::read(&rd), glb::read(&od)) else {
                rejected.push(format!("읽기 실패\t{k}"));
                continue;
            };
            let (br, bo) = (glb::bounds(&r), glb::bounds(&o));
            if !same_bounds(&br, &bo) {
                rejected.push(format!("크기 바뀜\t{k}\t{bo:?}\t{br:?}"));
                continue;
            }
            io(std::fs::write(server.join("models").join(format!("{k}.glb")), &rd))?;
            // GPL 모델은 원본 파일을 함께 둔다 (GPL 의 원본 제공)
            if lic == index::LICENSE_GPL {
                let base = key(&fp.model);
                let src = [(pk.wrl.join(format!("{base}.wrl")), "wrl"), (pk.step.join(format!("{base}.step")), "step")].into_iter().find(|(p, _)| p.exists());
                if let Some((p, ext)) = src {
                    io(std::fs::copy(&p, server.join("sources").join(format!("{base}.{ext}"))))?;
                    sources.push(format!("{base}.{ext}\t{PACKAGES3D_URL}/{KICAD_TAG}/{}.{ext}", fp.model));
                }
            }
            let sha = sha2::Sha256::digest(&rd).iter().map(|b| format!("{b:02x}")).collect();
            let bundled = in_bundle && lic == index::LICENSE_CC_BY_SA && rd.len() as u64 <= BUNDLE_MAX_BYTES;
            models.insert(k.clone(), IModel { name: k.clone(), size: rd.len() as u64, sha256: sha, bundled, license: lic.clone() });
        }
        footprints.push(IFootprint { lib: fp.lib.clone(), name: fp.name.clone(), pads: fp.pads.clone(), model: k });
    }
    sources.sort();
    sources.dedup();
    io(std::fs::write(server.join("sources").join("SOURCES.tsv"), sources.join("\n")))?;
    let ix = Index { version: index::INDEX_VERSION, source: format!("KiCad {KICAD_TAG}"), footprints, models: models.into_values().collect() };
    let json = ix.to_json();
    io(std::fs::write(server.join("index.json"), &json))?;
    // 앱: 압축 색인 + 앱에 넣을 모델
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    io(std::io::Write::write_all(&mut gz, json.as_bytes()))?;
    io(std::fs::write(app.join("index.json.gz"), io(gz.finish())?))?;
    for m in ix.models.iter().filter(|m| m.bundled) {
        let f = format!("{}.glb", m.name);
        io(std::fs::copy(server.join("models").join(&f), app.join("models").join(&f)))?;
    }
    copy_docs(&pk.docs, &server, true)?;
    copy_docs(&pk.docs, &app, false)?;
    io(std::fs::write(pk.out.join("_pack_rejected.tsv"), rejected.join("\n")))?;
    let total: u64 = ix.models.iter().map(|m| m.size).sum();
    let bundled: u64 = ix.models.iter().filter(|m| m.bundled).map(|m| m.size).sum();
    let gpl = ix.models.iter().filter(|m| m.license == index::LICENSE_GPL).count();
    eprintln!(
        "풋프린트 {}, 모델 {} ({:.1} MB, GPL {gpl}), 앱에 넣을 것 {} ({:.1} MB), 버림 {}",
        ix.footprints.len(),
        ix.models.len(),
        total as f64 / 1e6,
        ix.models.iter().filter(|m| m.bundled).count(),
        bundled as f64 / 1e6,
        rejected.len()
    );
    Ok(())
}
