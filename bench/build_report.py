#!/usr/bin/env python3
"""최종보고서 Markdown(submission/final-report.md)을 서식이 정비된 DOCX로 변환한다.

표준 라이브러리와 pandoc만 사용한다.
"""

from __future__ import annotations

import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

W_NS = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
R_NS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
REL_NS = "http://schemas.openxmlformats.org/package/2006/relationships"
CT_NS = "http://schemas.openxmlformats.org/package/2006/content-types"
WP_NS = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
A_NS = "http://schemas.openxmlformats.org/drawingml/2006/main"
PIC_NS = "http://schemas.openxmlformats.org/drawingml/2006/picture"
DC_NS = "http://purl.org/dc/elements/1.1/"
CP_NS = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties"

# A4: 210mm x 297mm, margins 20mm -> printable width 170mm = 9638 twips
A4_W, A4_H, MARGIN = 11906, 16838, 1134
CONTENT_TWIPS = A4_W - 2 * MARGIN
EMU_PER_INCH = 914400
MAX_IMG_IN = 6.25
TABLE_IMG_MAX_IN = 1.48

FONT_MAIN = "Malgun Gothic"
FONT_MONO = "Consolas"

NAMESPACES = {
    "w": W_NS, "r": R_NS, "wp": WP_NS, "a": A_NS, "pic": PIC_NS, "dc": DC_NS, "cp": CP_NS,
    "w14": "http://schemas.microsoft.com/office/word/2010/wordml",
    "w15": "http://schemas.microsoft.com/office/word/2012/wordml",
    "wpc": "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
    "mc": "http://schemas.openxmlformats.org/markup-compatibility/2006",
    "o": "urn:schemas-microsoft-com:office:office",
    "m": "http://schemas.openxmlformats.org/officeDocument/2006/math",
    "v": "urn:schemas-microsoft-com:vml",
    "w10": "urn:schemas-microsoft-com:office:word",
    "wps": "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
}

LUA_FILTER = r"""
function Link(el)
  local target = el.target or ""
  if not target:match("^https?://") and not target:match("^mailto:") and not target:match("^#") then
    return el.content
  end
  return el
end

function HorizontalRule()
  return {}
end
"""


def qn(ns: str, tag: str) -> str:
    return f"{{{ns}}}{tag}"


def w(tag: str) -> str:
    return qn(W_NS, tag)


def get_or_add(parent: ET.Element, tag: str) -> ET.Element:
    el = parent.find(tag)
    return el if el is not None else ET.SubElement(parent, tag)


def set_rfonts(rpr: ET.Element, font_ascii: str, font_ea: str = FONT_MAIN) -> None:
    rf = get_or_add(rpr, w("rFonts"))
    rf.attrib.update({w("ascii"): font_ascii, w("hAnsi"): font_ascii, w("cs"): font_ascii, w("eastAsia"): font_ea})
    for theme_attr in ("asciiTheme", "hAnsiTheme", "cstheme", "eastAsiaTheme"):
        rf.attrib.pop(w(theme_attr), None)


def set_sz(rpr: ET.Element, val: str) -> None:
    get_or_add(rpr, w("sz")).attrib[w("val")] = val
    get_or_add(rpr, w("szCs")).attrib[w("val")] = val


def set_shd(parent: ET.Element, fill: str) -> None:
    shd = get_or_add(parent, w("shd"))
    shd.attrib.update({w("val"): "clear", w("color"): "auto", w("fill"): fill})


def set_borders(parent: ET.Element, tag: str, spec: dict[str, tuple[str, str, str, str]]) -> None:
    container = get_or_add(parent, w(tag))
    for side, (val, sz, color, space) in spec.items():
        get_or_add(container, w(side)).attrib.update(
            {w("val"): val, w("sz"): sz, w("color"): color, w("space"): space}
        )


def set_spacing(ppr: ET.Element, before: str | None = None, after: str | None = None, line: str | None = None) -> None:
    sp = get_or_add(ppr, w("spacing"))
    if before is not None:
        sp.attrib[w("before")] = before
    if after is not None:
        sp.attrib[w("after")] = after
    if line is not None:
        sp.attrib.update({w("line"): line, w("lineRule"): "auto"})


def para_text(p: ET.Element) -> str:
    return "".join(t.text or "" for t in p.findall(f".//{w('t')}"))


def para_style(p: ET.Element) -> str:
    ppr = p.find(w("pPr"))
    ps = ppr.find(w("pStyle")) if ppr is not None else None
    return ps.attrib.get(w("val"), "") if ps is not None else ""


def register_namespaces() -> None:
    for prefix, uri in NAMESPACES.items():
        ET.register_namespace(prefix, uri)


def xml_field(rpr: str, name: str) -> str:
    return (
        f'<w:r>{rpr}<w:fldChar w:fldCharType="begin"/></w:r>'
        f'<w:r>{rpr}<w:instrText xml:space="preserve"> {name} </w:instrText></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="separate"/></w:r>'
        f'<w:r>{rpr}<w:t>1</w:t></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="end"/></w:r>'
    )


def style_styles_xml(xml_bytes: bytes) -> bytes:
    root = ET.fromstring(xml_bytes)

    dd = root.find(w("docDefaults"))
    if dd is not None:
        rprd = dd.find(w("rPrDefault"))
        if rprd is not None:
            rpr = get_or_add(rprd, w("rPr"))
            set_rfonts(rpr, FONT_MAIN)
            set_sz(rpr, "20")
            get_or_add(rpr, w("color")).attrib[w("val")] = "1E293B"
            get_or_add(rpr, w("lang")).attrib.update({w("eastAsia"): "ko-KR", w("val"): "en-US"})
        pprd = dd.find(w("pPrDefault"))
        if pprd is not None:
            set_spacing(get_or_add(pprd, w("pPr")), before="0", after="90", line="290")

    base = {"font": FONT_MAIN, "size": "20", "color": "1E293B", "before": "0", "after": "90", "line": "290"}
    box_border = dict.fromkeys(("top", "bottom", "left", "right"), ("single", "4", "CBD5E1", "4"))
    specs: dict[str, dict[str, object]] = {
        "Normal": base,
        "BodyText": base,
        "FirstParagraph": base,
        "Compact": {"font": FONT_MAIN, "size": "19", "color": "1E293B", "before": "20", "after": "45", "line": "276"},
        "Heading1": {
            "font": FONT_MAIN, "size": "44", "bold": True, "color": "0F172A",
            "before": "240", "after": "140", "line": "300", "align": "center", "keepNext": True,
        },
        "Heading2": {
            "font": FONT_MAIN, "size": "29", "bold": True, "color": "1E3A8A",
            "before": "320", "after": "120", "line": "280", "keepNext": True,
            "borders": {"bottom": ("single", "10", "2563EB", "4")},
        },
        "Heading3": {
            "font": FONT_MAIN, "size": "24", "bold": True, "color": "1E40AF",
            "before": "220", "after": "80", "line": "280", "keepNext": True,
        },
        "Heading4": {
            "font": FONT_MAIN, "size": "21", "bold": True, "color": "0F172A",
            "before": "160", "after": "60", "line": "276", "keepNext": True,
        },
        "BlockText": {
            "font": FONT_MAIN, "size": "18", "color": "1E293B", "before": "90", "after": "110", "line": "280",
            "shd": "F1F5F9", "borders": {"left": ("single", "18", "2563EB", "8")}, "ind": ("180", "140"),
        },
        "SourceCode": {
            "font": FONT_MONO, "size": "16", "color": "0F172A", "before": "30", "after": "30", "line": "240",
            "shd": "F8FAFC", "borders": box_border, "ind": ("120", "120"),
        },
        "ImageCaption": {
            "font": FONT_MAIN, "size": "17", "italic": False, "color": "475569",
            "before": "40", "after": "140", "line": "250", "align": "center",
        },
        "CaptionedFigure": {
            "font": FONT_MAIN, "size": "18", "color": "1E293B",
            "before": "100", "after": "40", "line": "240", "align": "center", "keepNext": True,
        },
        "VerbatimChar": {"font": FONT_MONO, "size": "17", "color": "0F172A", "shd": "F1F5F9"},
    }

    for st in root.findall(w("style")):
        spec = specs.get(st.attrib.get(w("styleId"), ""))
        if spec is None:
            rpr = st.find(w("rPr"))
            rf = rpr.find(w("rFonts")) if rpr is not None else None
            if rf is not None:
                rf.attrib[w("eastAsia")] = FONT_MAIN
            continue
        rpr = get_or_add(st, w("rPr"))
        set_rfonts(rpr, str(spec["font"]))
        set_sz(rpr, str(spec["size"]))
        col = get_or_add(rpr, w("color"))
        col.attrib[w("val")] = str(spec["color"])
        col.attrib.pop(w("themeColor"), None)
        col.attrib.pop(w("themeShade"), None)
        if spec.get("bold"):
            get_or_add(rpr, w("b"))
        if spec.get("italic") is False:
            for tag_i in (w("i"), w("iCs")):
                el_i = rpr.find(tag_i)
                if el_i is not None:
                    rpr.remove(el_i)
        if st.attrib.get(w("type"), "paragraph") != "paragraph":
            if "shd" in spec:
                set_shd(rpr, str(spec["shd"]))
            continue

        ppr = get_or_add(st, w("pPr"))
        set_spacing(ppr, str(spec["before"]), str(spec["after"]), str(spec["line"]))
        if "align" in spec:
            get_or_add(ppr, w("jc")).attrib[w("val")] = str(spec["align"])
        if spec.get("keepNext"):
            get_or_add(ppr, w("keepNext"))
            get_or_add(ppr, w("keepLines"))
        if "shd" in spec:
            set_shd(ppr, str(spec["shd"]))
        if "ind" in spec:
            left, right = spec["ind"]  # type: ignore[misc]
            get_or_add(ppr, w("ind")).attrib.update({w("left"): left, w("right"): right})
        if "borders" in spec:
            set_borders(ppr, "pBdr", spec["borders"])  # type: ignore[arg-type]

    return ET.tostring(root, encoding="utf-8", xml_declaration=True)


def set_extent_width(drawing: ET.Element, target_in: float) -> None:
    ext = drawing.find(f".//{qn(WP_NS, 'extent')}")
    if ext is None:
        return
    cx, cy = int(ext.attrib.get("cx", "0")), int(ext.attrib.get("cy", "0"))
    if cx <= 0 or cy <= 0:
        return
    new_cx = int(round(target_in * EMU_PER_INCH))
    new_cy = int(round(cy * (new_cx / cx)))
    ext.attrib.update({"cx": str(new_cx), "cy": str(new_cy)})
    a_ext = drawing.find(f".//{qn(PIC_NS, 'spPr')}/{qn(A_NS, 'xfrm')}/{qn(A_NS, 'ext')}")
    if a_ext is not None:
        a_ext.attrib.update({"cx": str(new_cx), "cy": str(new_cy)})


def style_table(tbl: ET.Element) -> None:
    rows = tbl.findall(w("tr"))
    if not rows:
        return
    ncols = max(len(r.findall(w("tc"))) for r in rows)
    has_images = tbl.find(f".//{w('drawing')}") is not None

    tblpr = get_or_add(tbl, w("tblPr"))
    get_or_add(tblpr, w("tblW")).attrib.update({w("w"): str(CONTENT_TWIPS), w("type"): "dxa"})
    get_or_add(tblpr, w("jc")).attrib[w("val")] = "center"
    get_or_add(tblpr, w("tblLayout")).attrib[w("type")] = "fixed" if has_images else "autofit"

    b_spec = {
        "top": ("single", "8", "334155", "0"),
        "bottom": ("single", "8", "334155", "0"),
        "left": ("single", "4", "CBD5E1", "0") if has_images else ("none", "0", "auto", "0"),
        "right": ("single", "4", "CBD5E1", "0") if has_images else ("none", "0", "auto", "0"),
        "insideH": ("single", "4", "CBD5E1", "0"),
        "insideV": ("single", "4", "CBD5E1" if has_images else "E2E8F0", "0"),
    }
    get_or_add(tblpr, w("tblBorders")).clear()
    set_borders(tblpr, "tblBorders", b_spec)

    pad_lr, pad_tb = ("50", "60") if has_images else (("65", "55") if ncols >= 5 else ("95", "70"))
    cellmar = get_or_add(tblpr, w("tblCellMar"))
    cellmar.clear()
    for side, val in (("top", pad_tb), ("bottom", pad_tb), ("left", pad_lr), ("right", pad_lr)):
        ET.SubElement(cellmar, w(side), {w("w"): val, w("type"): "dxa"})

    col_widths = [CONTENT_TWIPS // ncols] * ncols
    col_widths[-1] += CONTENT_TWIPS - sum(col_widths)
    grid = tbl.find(w("tblGrid"))
    if grid is not None:
        grid.clear()
        for cw in col_widths:
            ET.SubElement(grid, w("gridCol"), {w("w"): str(cw)})

    hdr_sz, body_sz = ("17", "16") if ncols >= 5 else ("18", "17")
    for r_idx, row in enumerate(rows):
        trpr = get_or_add(row, w("trPr"))
        get_or_add(trpr, w("cantSplit"))
        is_header = r_idx == 0
        if is_header:
            get_or_add(trpr, w("tblHeader"))

        for c_idx, tc in enumerate(row.findall(w("tc"))):
            tcpr = get_or_add(tc, w("tcPr"))
            if c_idx < len(col_widths):
                get_or_add(tcpr, w("tcW")).attrib.update({w("w"): str(col_widths[c_idx]), w("type"): "dxa"})
            get_or_add(tcpr, w("vAlign")).attrib[w("val")] = "center"
            set_shd(tcpr, "EFF6FF" if is_header else ("F8FAFC" if not has_images and r_idx % 2 == 0 else "FFFFFF"))

            for p in tc.findall(w("p")):
                ppr = get_or_add(p, w("pPr"))
                set_spacing(ppr, before="15", after="15", line="240")
                if has_images:
                    get_or_add(ppr, w("jc")).attrib[w("val")] = "center"
                for run in p.findall(f".//{w('r')}"):
                    rpr = get_or_add(run, w("rPr"))
                    set_rfonts(rpr, FONT_MAIN)
                    set_sz(rpr, hdr_sz if is_header else body_sz)
                    if is_header:
                        get_or_add(rpr, w("b"))
                        get_or_add(rpr, w("color")).attrib[w("val")] = "1E3A8A"
                for drawing in p.findall(f".//{w('drawing')}"):
                    cell_in = (col_widths[c_idx] / 1440.0) - 0.16 if c_idx < len(col_widths) else TABLE_IMG_MAX_IN
                    set_extent_width(drawing, min(TABLE_IMG_MAX_IN, max(1.0, cell_in)))


def style_cover_and_layout(root: ET.Element) -> None:
    body = root.find(w("body"))
    if body is None:
        return
    children = list(body)
    cover_h2 = sec1 = sec9 = None
    for idx, el in enumerate(children):
        if el.tag == w("p") and para_style(el) == "Heading2":
            txt = para_text(el).strip()
            if txt == "보고서 표지":
                cover_h2 = idx
            elif txt.startswith("1. 문제 정의"):
                sec1 = idx
            elif txt.startswith("9. 부록"):
                sec9 = idx

    if children and children[0].tag == w("p") and para_style(children[0]) == "Heading1":
        ppr = get_or_add(children[0], w("pPr"))
        set_spacing(ppr, before="1200", after="200")
        set_borders(ppr, "pBdr", {"top": ("single", "18", "1E3A8A", "12"), "bottom": ("single", "18", "1E3A8A", "12")})
    if cover_h2 is not None:
        ppr = get_or_add(children[cover_h2], w("pPr"))
        get_or_add(ppr, w("jc")).attrib[w("val")] = "center"
        pbdr = ppr.find(w("pBdr"))
        if pbdr is not None:
            ppr.remove(pbdr)
        set_spacing(ppr, before="260", after="220")
    if sec1 is not None:
        for el in children[1:sec1]:
            if el.tag == w("p") and para_style(el) != "Heading2":
                set_spacing(get_or_add(el, w("pPr")), before="80", after="100", line="310")
        get_or_add(get_or_add(children[sec1], w("pPr")), w("pageBreakBefore"))
    if sec9 is not None:
        get_or_add(get_or_add(children[sec9], w("pPr")), w("pageBreakBefore"))

    fig_num = 0
    for idx, el in enumerate(children):
        if el.tag == w("tbl"):
            style_table(el)
            continue
        if el.tag != w("p"):
            continue
        if para_style(el) == "SourceCode":
            get_or_add(get_or_add(el, w("pPr")), w("keepLines"))
            for run in el.findall(f".//{w('r')}"):
                set_rfonts(get_or_add(run, w("rPr")), FONT_MONO)
        drawings = el.findall(f".//{w('drawing')}")
        if not drawings:
            continue
        fig_num += 1
        ppr = get_or_add(el, w("pPr"))
        get_or_add(ppr, w("jc")).attrib[w("val")] = "center"
        get_or_add(ppr, w("keepNext"))
        set_spacing(ppr, before="120", after="40")
        for dr in drawings:
            ext = dr.find(f".//{qn(WP_NS, 'extent')}")
            if ext is not None:
                cur_in = int(ext.attrib.get("cx", "0")) / EMU_PER_INCH
                set_extent_width(dr, min(MAX_IMG_IN, max(cur_in, 5.95)) if cur_in > 3.5 else min(MAX_IMG_IN, cur_in))
        if idx + 1 < len(children) and para_style(children[idx + 1]) == "ImageCaption":
            first_t = children[idx + 1].find(f".//{w('t')}")
            if first_t is not None and first_t.text and not first_t.text.startswith("그림 "):
                first_t.text = f"그림 {fig_num}. {first_t.text}"


def make_header_xml() -> bytes:
    return (
        f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="{W_NS}">'
        '<w:p><w:pPr><w:jc w:val="right"/>'
        '<w:pBdr><w:bottom w:val="single" w:sz="4" w:space="4" w:color="CBD5E1"/></w:pBdr>'
        '<w:spacing w:before="0" w:after="60"/></w:pPr>'
        f'<w:r><w:rPr><w:rFonts w:ascii="{FONT_MAIN}" w:hAnsi="{FONT_MAIN}" w:eastAsia="{FONT_MAIN}" w:cs="{FONT_MAIN}"/>'
        '<w:color w:val="64748B"/><w:sz w:val="17"/><w:szCs w:val="17"/></w:rPr>'
        '<w:t>IPC Filter Farm — IPC 성능 분석과 설계 검증</w:t></w:r></w:p></w:hdr>'
    ).encode("utf-8")


def make_footer_xml() -> bytes:
    rpr = (
        f'<w:rPr><w:rFonts w:ascii="{FONT_MAIN}" w:hAnsi="{FONT_MAIN}" w:eastAsia="{FONT_MAIN}" w:cs="{FONT_MAIN}"/>'
        '<w:color w:val="475569"/><w:sz w:val="18"/><w:szCs w:val="18"/></w:rPr>'
    )
    return (
        f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="{W_NS}">'
        '<w:p><w:pPr><w:jc w:val="center"/>'
        '<w:pBdr><w:top w:val="single" w:sz="4" w:space="4" w:color="CBD5E1"/></w:pBdr>'
        '<w:spacing w:before="60" w:after="0"/></w:pPr>'
        f'<w:r>{rpr}<w:t xml:space="preserve">- </w:t></w:r>{xml_field(rpr, "PAGE")}'
        f'<w:r>{rpr}<w:t xml:space="preserve"> / </w:t></w:r>{xml_field(rpr, "NUMPAGES")}'
        f'<w:r>{rpr}<w:t xml:space="preserve"> -</w:t></w:r></w:p></w:ftr>'
    ).encode("utf-8")


def wire_page_setup_and_hdr_ftr(
    doc_bytes: bytes, rels_bytes: bytes, ct_bytes: bytes
) -> tuple[bytes, bytes, bytes]:
    doc_root, rels_root, ct_root = map(ET.fromstring, (doc_bytes, rels_bytes, ct_bytes))
    next_id = max((int(m.group(1)) for el in rels_root if (m := re.match(r"^rId(\d+)$", el.attrib.get("Id", "")))), default=1) + 1
    hdr_rid, ftr_rid = f"rId{next_id}", f"rId{next_id + 1}"

    for rid, kind, target in ((hdr_rid, "header", "header1.xml"), (ftr_rid, "footer", "footer1.xml")):
        ET.SubElement(rels_root, qn(REL_NS, "Relationship"), {
            "Id": rid, "Type": f"http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}", "Target": target,
        })
        part = f"/word/{target}"
        if part not in {el.attrib.get("PartName", "") for el in ct_root}:
            ET.SubElement(ct_root, qn(CT_NS, "Override"), {
                "PartName": part, "ContentType": f"application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}+xml",
            })

    body = doc_root.find(w("body"))
    if body is not None:
        sect = get_or_add(body, w("sectPr"))
        for old_tag in ("headerReference", "footerReference", "pgSz", "pgMar", "titlePg"):
            for old in list(sect.findall(w(old_tag))):
                sect.remove(old)
        ET.SubElement(sect, w("headerReference"), {w("type"): "default", qn(R_NS, "id"): hdr_rid})
        ET.SubElement(sect, w("footerReference"), {w("type"): "default", qn(R_NS, "id"): ftr_rid})
        ET.SubElement(sect, w("pgSz"), {w("w"): str(A4_W), w("h"): str(A4_H)})
        ET.SubElement(sect, w("pgMar"), {
            w("top"): str(MARGIN), w("right"): str(MARGIN), w("bottom"): str(MARGIN), w("left"): str(MARGIN),
            w("header"): "567", w("footer"): "567", w("gutter"): "0",
        })
        ET.SubElement(sect, w("titlePg"))

    style_cover_and_layout(doc_root)
    ET.register_namespace("", REL_NS)
    rels_out = ET.tostring(rels_root, encoding="utf-8", xml_declaration=True)
    ET.register_namespace("", CT_NS)
    ct_out = ET.tostring(ct_root, encoding="utf-8", xml_declaration=True)
    register_namespaces()
    return ET.tostring(doc_root, encoding="utf-8", xml_declaration=True), rels_out, ct_out


def update_core_props(core_bytes: bytes) -> bytes:
    root = ET.fromstring(core_bytes)
    get_or_add(root, qn(DC_NS, "title")).text = "IPC Filter Farm — IPC 성능 분석과 설계 검증"
    get_or_add(root, qn(DC_NS, "creator")).text = "IPC Filter Farm (정상겸, 김준서, 안현빈)"
    get_or_add(root, qn(DC_NS, "subject")).text = "멀티클라이언트 이미지 필터 처리 서버의 IPC 예측·구현·검증·개선"
    return ET.tostring(root, encoding="utf-8", xml_declaration=True)


def build_report(src_md: Path, dst_docx: Path) -> None:
    register_namespaces()
    src_md, dst_docx = src_md.resolve(), dst_docx.resolve()
    dst_docx.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ipcff-report-") as tmp:
        tmp_dir = Path(tmp)
        lua_path, raw_docx, styled_docx = tmp_dir / "clean_docx.lua", tmp_dir / "raw.docx", tmp_dir / "styled.docx"
        lua_path.write_text(LUA_FILTER, encoding="utf-8")
        hl_help = subprocess.run(["pandoc", "--help"], capture_output=True, text=True, check=True).stdout
        hl_flag = "--syntax-highlighting=tango" if "--syntax-highlighting" in hl_help else "--highlight-style=tango"
        subprocess.run([
            "pandoc", src_md.name,
            "--from=markdown+pipe_tables+grid_tables+fenced_code_blocks+backtick_code_blocks+auto_identifiers-smart",
            "--to=docx", f"--lua-filter={lua_path}", hl_flag, "-o", str(raw_docx),
        ], cwd=src_md.parent, check=True)
        with zipfile.ZipFile(raw_docx, "r") as zin:
            items = {name: zin.read(name) for name in zin.namelist()}
        items["word/styles.xml"] = style_styles_xml(items["word/styles.xml"])
        items["word/document.xml"], items["word/_rels/document.xml.rels"], items["[Content_Types].xml"] = (
            wire_page_setup_and_hdr_ftr(
                items["word/document.xml"], items["word/_rels/document.xml.rels"], items["[Content_Types].xml"]
            )
        )
        items["word/header1.xml"] = make_header_xml()
        items["word/footer1.xml"] = make_footer_xml()
        if "docProps/core.xml" in items:
            items["docProps/core.xml"] = update_core_props(items["docProps/core.xml"])
        with zipfile.ZipFile(styled_docx, "w", compression=zipfile.ZIP_DEFLATED) as zout:
            for name, data in items.items():
                zout.writestr(name, data)
        shutil.move(str(styled_docx), str(dst_docx))


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        print(f"Usage: {argv[0]} <input.md> <output.docx>", file=sys.stderr)
        return 2
    build_report(Path(argv[1]), Path(argv[2]))
    print(f"Generated {argv[2]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
