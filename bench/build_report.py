#!/usr/bin/env python3
"""최종보고서 Markdown(submission/final-report.md)을 서식이 정비된 DOCX로 변환한다.

표준 라이브러리와 pandoc만 사용한다.
- 단독 DOCX에서 깨지는 상대 경로(.md / ../) 하이퍼링크를 일반 텍스트로 정리한다.
- A4 용지·한글 글꼴·표지 페이지 분리·쪽 번호(머리글/바닥글)·표 서식·관찰/코드 박스를 적용한다.
- 4열 데모 이미지 표의 이미지 폭 초과를 방지하고 단독 그림을 본문 폭에 맞게 중앙 정렬한다.
"""

from __future__ import annotations

import os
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
XML_NS = "http://www.w3.org/XML/1998/namespace"
DC_NS = "http://purl.org/dc/elements/1.1/"
CP_NS = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties"

# A4: 210mm x 297mm, margins 20mm -> printable width 170mm = 9638 twips = 6.693 in
A4_W = 11906
A4_H = 16838
MARGIN = 1134
CONTENT_TWIPS = A4_W - 2 * MARGIN  # 9638
EMU_PER_INCH = 914400
MAX_IMG_IN = 6.25
TABLE_IMG_MAX_IN = 1.48

FONT_MAIN = "Malgun Gothic"
FONT_MONO = "Consolas"

LUA_FILTER = r"""
function Link(el)
  local target = el.target or ""
  -- 단독 DOCX에서 깨지는 저장소 내부 상대 경로 링크를 일반 텍스트로 치환
  if not target:match("^https?://") and not target:match("^mailto:") and not target:match("^#") then
    return el.content
  end
  return el
end

function HorizontalRule()
  -- 장 구분용 마크다운 수평선은 표지 분리를 제외하고 제거 (제목 하단 테두리로 대체)
  return {}
end
"""


def qn(ns: str, tag: str) -> str:
    return f"{{{ns}}}{tag}"


def w(tag: str) -> str:
    return qn(W_NS, tag)


def sub(parent: ET.Element, tag: str, attrib: dict[str, str] | None = None) -> ET.Element:
    return ET.SubElement(parent, tag, attrib or {})


def get_or_add(parent: ET.Element, tag: str) -> ET.Element:
    el = parent.find(tag)
    if el is None:
        el = ET.SubElement(parent, tag)
    return el


def set_rfonts(rpr: ET.Element, font_ascii: str, font_ea: str = FONT_MAIN) -> None:
    rf = get_or_add(rpr, w("rFonts"))
    rf.attrib[w("ascii")] = font_ascii
    rf.attrib[w("hAnsi")] = font_ascii
    rf.attrib[w("cs")] = font_ascii
    rf.attrib[w("eastAsia")] = font_ea
    for theme_attr in ("asciiTheme", "hAnsiTheme", "cstheme", "eastAsiaTheme"):
        rf.attrib.pop(w(theme_attr), None)


def para_text(p: ET.Element) -> str:
    return "".join(t.text or "" for t in p.findall(f".//{w('t')}"))


def para_style(p: ET.Element) -> str:
    ppr = p.find(w("pPr"))
    if ppr is None:
        return ""
    ps = ppr.find(w("pStyle"))
    return ps.attrib.get(w("val"), "") if ps is not None else ""


def add_page_break_before(p: ET.Element) -> None:
    ppr = get_or_add(p, w("pPr"))
    if ppr.find(w("pageBreakBefore")) is None:
        sub(ppr, w("pageBreakBefore"))


def register_namespaces() -> None:
    prefixes = {
        "w": W_NS,
        "r": R_NS,
        "wp": WP_NS,
        "a": A_NS,
        "pic": PIC_NS,
        "dc": DC_NS,
        "cp": CP_NS,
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
    for prefix, uri in prefixes.items():
        ET.register_namespace(prefix, uri)


def style_styles_xml(xml_bytes: bytes) -> bytes:
    root = ET.fromstring(xml_bytes)

    # DocDefaults
    dd = root.find(w("docDefaults"))
    if dd is not None:
        rprd = dd.find(w("rPrDefault"))
        if rprd is not None:
            rpr = get_or_add(rprd, w("rPr"))
            set_rfonts(rpr, FONT_MAIN, FONT_MAIN)
            sz = get_or_add(rpr, w("sz"))
            sz.attrib[w("val")] = "20"  # 10pt
            szcs = get_or_add(rpr, w("szCs"))
            szcs.attrib[w("val")] = "20"
            col = get_or_add(rpr, w("color"))
            col.attrib[w("val")] = "1E293B"
            lang = get_or_add(rpr, w("lang"))
            lang.attrib[w("eastAsia")] = "ko-KR"
            lang.attrib[w("val")] = "en-US"
        pprd = dd.find(w("pPrDefault"))
        if pprd is not None:
            ppr = get_or_add(pprd, w("pPr"))
            sp = get_or_add(ppr, w("spacing"))
            sp.attrib[w("line")] = "290"
            sp.attrib[w("lineRule")] = "auto"
            sp.attrib[w("after")] = "90"
            sp.attrib[w("before")] = "0"

    style_specs: dict[str, dict[str, object]] = {
        "Normal": {
            "font": FONT_MAIN, "size": "20", "color": "1E293B",
            "before": "0", "after": "90", "line": "290",
        },
        "BodyText": {
            "font": FONT_MAIN, "size": "20", "color": "1E293B",
            "before": "0", "after": "90", "line": "290",
        },
        "FirstParagraph": {
            "font": FONT_MAIN, "size": "20", "color": "1E293B",
            "before": "0", "after": "90", "line": "290",
        },
        "Compact": {
            "font": FONT_MAIN, "size": "19", "color": "1E293B",
            "before": "20", "after": "45", "line": "276",
        },
        "Heading1": {
            "font": FONT_MAIN, "size": "44", "bold": True, "color": "0F172A",
            "before": "240", "after": "140", "line": "300", "align": "center", "keepNext": True,
        },
        "Heading2": {
            "font": FONT_MAIN, "size": "29", "bold": True, "color": "1E3A8A",
            "before": "320", "after": "120", "line": "280", "keepNext": True,
            "bottomBorder": ("single", "10", "2563EB", "4"),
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
            "font": FONT_MAIN, "size": "18.5", "color": "1E293B",
            "before": "90", "after": "110", "line": "280",
            "shd": "F1F5F9", "leftBorder": ("single", "18", "2563EB", "8"),
            "indLeft": "180", "indRight": "140",
        },
        "SourceCode": {
            "font": FONT_MONO, "size": "16", "color": "0F172A",
            "before": "30", "after": "30", "line": "240",
            "shd": "F8FAFC", "boxBorder": ("single", "4", "CBD5E1", "4"),
            "indLeft": "120", "indRight": "120",
        },
        "ImageCaption": {
            "font": FONT_MAIN, "size": "17", "italic": False, "color": "475569",
            "before": "40", "after": "140", "line": "250", "align": "center",
        },
        "CaptionedFigure": {
            "font": FONT_MAIN, "size": "18", "color": "1E293B",
            "before": "100", "after": "40", "line": "240", "align": "center", "keepNext": True,
        },
        "VerbatimChar": {
            "font": FONT_MONO, "size": "17", "color": "0F172A", "shd": "F1F5F9",
        },
    }

    for st in root.findall(w("style")):
        sid = st.attrib.get(w("styleId"), "")
        if sid not in style_specs:
            # Ensure every style has Korean-capable font
            rpr = st.find(w("rPr"))
            if rpr is not None:
                rf = rpr.find(w("rFonts"))
                if rf is not None:
                    rf.attrib[w("eastAsia")] = FONT_MAIN
            continue
        spec = style_specs[sid]
        stype = st.attrib.get(w("type"), "paragraph")
        rpr = get_or_add(st, w("rPr"))
        font_name = str(spec["font"])
        set_rfonts(rpr, font_name, FONT_MAIN)
        sz_val = str(int(round(float(str(spec["size"])))))
        get_or_add(rpr, w("sz")).attrib[w("val")] = sz_val
        get_or_add(rpr, w("szCs")).attrib[w("val")] = sz_val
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
        if stype == "character" and "shd" in spec:
            shd = get_or_add(rpr, w("shd"))
            shd.attrib[w("val")] = "clear"
            shd.attrib[w("color")] = "auto"
            shd.attrib[w("fill")] = str(spec["shd"])

        if stype == "paragraph":
            ppr = get_or_add(st, w("pPr"))
            sp = get_or_add(ppr, w("spacing"))
            if "before" in spec:
                sp.attrib[w("before")] = str(spec["before"])
            if "after" in spec:
                sp.attrib[w("after")] = str(spec["after"])
            if "line" in spec:
                sp.attrib[w("line")] = str(spec["line"])
                sp.attrib[w("lineRule")] = "auto"
            if "align" in spec:
                get_or_add(ppr, w("jc")).attrib[w("val")] = str(spec["align"])
            if spec.get("keepNext"):
                get_or_add(ppr, w("keepNext"))
                get_or_add(ppr, w("keepLines"))
            if "shd" in spec:
                shd = get_or_add(ppr, w("shd"))
                shd.attrib[w("val")] = "clear"
                shd.attrib[w("color")] = "auto"
                shd.attrib[w("fill")] = str(spec["shd"])
            if "indLeft" in spec or "indRight" in spec:
                ind = get_or_add(ppr, w("ind"))
                if "indLeft" in spec:
                    ind.attrib[w("left")] = str(spec["indLeft"])
                if "indRight" in spec:
                    ind.attrib[w("right")] = str(spec["indRight"])
            if "bottomBorder" in spec:
                val, szb, colorb, spaceb = spec["bottomBorder"]  # type: ignore[misc]
                pbdr = get_or_add(ppr, w("pBdr"))
                b = get_or_add(pbdr, w("bottom"))
                b.attrib.update({w("val"): val, w("sz"): szb, w("color"): colorb, w("space"): spaceb})
            if "leftBorder" in spec:
                val, szb, colorb, spaceb = spec["leftBorder"]  # type: ignore[misc]
                pbdr = get_or_add(ppr, w("pBdr"))
                b = get_or_add(pbdr, w("left"))
                b.attrib.update({w("val"): val, w("sz"): szb, w("color"): colorb, w("space"): spaceb})
            if "boxBorder" in spec:
                val, szb, colorb, spaceb = spec["boxBorder"]  # type: ignore[misc]
                pbdr = get_or_add(ppr, w("pBdr"))
                for side in ("top", "bottom", "left", "right"):
                    b = get_or_add(pbdr, w(side))
                    b.attrib.update({w("val"): val, w("sz"): szb, w("color"): colorb, w("space"): spaceb})

    return ET.tostring(root, encoding="utf-8", xml_declaration=True)


def set_extent_width(drawing: ET.Element, target_in: float) -> None:
    ext = drawing.find(f".//{qn(WP_NS, 'extent')}")
    if ext is None:
        return
    cx = int(ext.attrib.get("cx", "0"))
    cy = int(ext.attrib.get("cy", "0"))
    if cx <= 0 or cy <= 0:
        return
    new_cx = int(round(target_in * EMU_PER_INCH))
    new_cy = int(round(cy * (new_cx / cx)))
    ext.attrib["cx"] = str(new_cx)
    ext.attrib["cy"] = str(new_cy)
    a_ext = drawing.find(f".//{qn(PIC_NS, 'spPr')}/{qn(A_NS, 'xfrm')}/{qn(A_NS, 'ext')}")
    if a_ext is not None:
        a_ext.attrib["cx"] = str(new_cx)
        a_ext.attrib["cy"] = str(new_cy)


def style_table(tbl: ET.Element) -> None:
    rows = tbl.findall(w("tr"))
    if not rows:
        return
    ncols = max(len(r.findall(w("tc"))) for r in rows)
    has_images = tbl.find(f".//{w('drawing')}") is not None

    tblpr = get_or_add(tbl, w("tblPr"))
    # Full printable width
    tblw = get_or_add(tblpr, w("tblW"))
    tblw.attrib[w("w")] = str(CONTENT_TWIPS)
    tblw.attrib[w("type")] = "dxa"

    jc = get_or_add(tblpr, w("jc"))
    jc.attrib[w("val")] = "center"

    layout = get_or_add(tblpr, w("tblLayout"))
    layout.attrib[w("type")] = "autofit" if not has_images else "fixed"

    # Borders
    borders = get_or_add(tblpr, w("tblBorders"))
    borders.clear()
    b_spec = {
        "top": ("single", "8", "334155"),
        "bottom": ("single", "8", "334155"),
        "left": ("none", "0", "auto"),
        "right": ("none", "0", "auto"),
        "insideH": ("single", "4", "CBD5E1"),
        "insideV": ("single", "4", "E2E8F0"),
    }
    if has_images:
        b_spec["left"] = ("single", "4", "CBD5E1")
        b_spec["right"] = ("single", "4", "CBD5E1")
        b_spec["insideV"] = ("single", "4", "CBD5E1")
    for side, (val, sz, color) in b_spec.items():
        b = sub(borders, w(side))
        b.attrib[w("val")] = val
        b.attrib[w("sz")] = sz
        b.attrib[w("space")] = "0"
        b.attrib[w("color")] = color

    # Cell padding
    cellmar = get_or_add(tblpr, w("tblCellMar"))
    cellmar.clear()
    pad_lr = "65" if ncols >= 5 else "95"
    pad_tb = "55" if ncols >= 5 else "70"
    if has_images:
        pad_lr, pad_tb = "50", "60"
    for side, val in (("top", pad_tb), ("bottom", pad_tb), ("left", pad_lr), ("right", pad_lr)):
        m = sub(cellmar, w(side))
        m.attrib[w("w")] = val
        m.attrib[w("type")] = "dxa"

    # Compute sensible column widths for tblGrid
    grid = tbl.find(w("tblGrid"))
    if grid is not None and ncols > 0:
        if has_images:
            col_widths = [CONTENT_TWIPS // ncols] * ncols
            col_widths[-1] += CONTENT_TWIPS - sum(col_widths)
        else:
            # Estimate relative weights from header/body text lengths
            weights = [1.0] * ncols
            for r_idx, row in enumerate(rows[:10]):
                for c_idx, tc in enumerate(row.findall(w("tc"))):
                    if c_idx >= ncols:
                        continue
                    txt = "".join(t.text or "" for t in tc.findall(f".//{w('t')}")).strip()
                    ln = max(len(txt), 4)
                    # Cap extreme weight skew
                    weights[c_idx] = max(weights[c_idx], min(float(ln), 42.0) ** 0.72)
            total_w = sum(weights)
            col_widths = [max(750, int(round(CONTENT_TWIPS * (wt / total_w)))) for wt in weights]
            diff = CONTENT_TWIPS - sum(col_widths)
            col_widths[-1] += diff

        grid.clear()
        for cw in col_widths:
            sub(grid, w("gridCol"), {w("w"): str(cw)})
    else:
        col_widths = [CONTENT_TWIPS // max(ncols, 1)] * max(ncols, 1)

    # Font size scaled gently for dense multi-column numeric tables
    body_sz = "16" if ncols >= 5 else "17"
    hdr_sz = "17" if ncols >= 5 else "18"

    for r_idx, row in enumerate(rows):
        trpr = get_or_add(row, w("trPr"))
        get_or_add(trpr, w("cantSplit"))
        is_header = r_idx == 0
        if is_header:
            get_or_add(trpr, w("tblHeader"))

        tcs = row.findall(w("tc"))
        for c_idx, tc in enumerate(tcs):
            tcpr = get_or_add(tc, w("tcPr"))
            if c_idx < len(col_widths):
                tcw = get_or_add(tcpr, w("tcW"))
                tcw.attrib[w("w")] = str(col_widths[c_idx])
                tcw.attrib[w("type")] = "dxa"
            va = get_or_add(tcpr, w("vAlign"))
            va.attrib[w("val")] = "center"

            # Shading
            shd = get_or_add(tcpr, w("shd"))
            shd.attrib[w("val")] = "clear"
            shd.attrib[w("color")] = "auto"
            if is_header:
                shd.attrib[w("fill")] = "EFF6FF"
            elif has_images:
                shd.attrib[w("fill")] = "FFFFFF"
            else:
                shd.attrib[w("fill")] = "F8FAFC" if (r_idx % 2 == 0) else "FFFFFF"

            # Style paragraphs and runs inside cells
            for p in tc.findall(w("p")):
                ppr = get_or_add(p, w("pPr"))
                sp = get_or_add(ppr, w("spacing"))
                sp.attrib[w("before")] = "15"
                sp.attrib[w("after")] = "15"
                sp.attrib[w("line")] = "240"
                sp.attrib[w("lineRule")] = "auto"
                if has_images:
                    get_or_add(ppr, w("jc")).attrib[w("val")] = "center"
                for run in p.findall(f".//{w('r')}"):
                    rpr = get_or_add(run, w("rPr"))
                    set_rfonts(rpr, FONT_MAIN, FONT_MAIN)
                    get_or_add(rpr, w("sz")).attrib[w("val")] = hdr_sz if is_header else body_sz
                    get_or_add(rpr, w("szCs")).attrib[w("val")] = hdr_sz if is_header else body_sz
                    if is_header:
                        get_or_add(rpr, w("b"))
                        col = get_or_add(rpr, w("color"))
                        col.attrib[w("val")] = "1E3A8A"
                for drawing in p.findall(f".//{w('drawing')}"):
                    # Fit cleanly into multi-column cell width
                    cell_in = (col_widths[c_idx] / 1440.0) - 0.16 if c_idx < len(col_widths) else TABLE_IMG_MAX_IN
                    set_extent_width(drawing, min(TABLE_IMG_MAX_IN, max(1.0, cell_in)))


def style_cover_and_layout(root: ET.Element) -> None:
    body = root.find(w("body"))
    if body is None:
        return

    children = list(body)
    # 1) Cover page styling: everything before "## 1. 문제 정의 및 요구사항 분석"
    sec1_idx = None
    sec9_idx = None
    cover_h2_idx = None
    for idx, el in enumerate(children):
        if el.tag == w("p"):
            txt = para_text(el).strip()
            st = para_style(el)
            if txt == "보고서 표지" and st == "Heading2":
                cover_h2_idx = idx
            elif txt.startswith("1. 문제 정의") and st == "Heading2":
                sec1_idx = idx
            elif txt.startswith("9. 부록") and st == "Heading2":
                sec9_idx = idx

    # Format cover title block
    if children and children[0].tag == w("p") and para_style(children[0]) == "Heading1":
        p0 = children[0]
        ppr = get_or_add(p0, w("pPr"))
        sp = get_or_add(ppr, w("spacing"))
        sp.attrib[w("before")] = "1200"
        sp.attrib[w("after")] = "200"
        # Add an accent top & bottom border on cover title
        pbdr = get_or_add(ppr, w("pBdr"))
        for side, sz in (("top", "18"), ("bottom", "18")):
            b = get_or_add(pbdr, w(side))
            b.attrib.update({w("val"): "single", w("sz"): sz, w("color"): "1E3A8A", w("space"): "12"})

    if cover_h2_idx is not None:
        p_cov = children[cover_h2_idx]
        ppr = get_or_add(p_cov, w("pPr"))
        get_or_add(ppr, w("jc")).attrib[w("val")] = "center"
        pbdr = ppr.find(w("pBdr"))
        if pbdr is not None:
            ppr.remove(pbdr)
        sp = get_or_add(ppr, w("spacing"))
        sp.attrib[w("before")] = "260"
        sp.attrib[w("after")] = "220"

    # Give cover metadata bullets extra breathing room
    if sec1_idx is not None:
        for el in children[1:sec1_idx]:
            if el.tag == w("p") and para_style(el) != "Heading2":
                ppr = get_or_add(el, w("pPr"))
                sp = get_or_add(ppr, w("spacing"))
                sp.attrib[w("before")] = "80"
                sp.attrib[w("after")] = "100"
                sp.attrib[w("line")] = "310"
        # Start Section 1 on a clean new page (Page 2)
        add_page_break_before(children[sec1_idx])

    # Start Appendix (Section 9) on a fresh page
    if sec9_idx is not None:
        add_page_break_before(children[sec9_idx])

    # 2) Standalone figures (outside tables): size to <= MAX_IMG_IN, center, keep with caption
    fig_num = 0
    for idx, el in enumerate(children):
        if el.tag == w("tbl"):
            style_table(el)
            continue
        if el.tag != w("p"):
            continue
        drawings = el.findall(f".//{w('drawing')}")
        if drawings:
            fig_num += 1
            ppr = get_or_add(el, w("pPr"))
            get_or_add(ppr, w("jc")).attrib[w("val")] = "center"
            get_or_add(ppr, w("keepNext"))
            sp = get_or_add(ppr, w("spacing"))
            sp.attrib[w("before")] = "120"
            sp.attrib[w("after")] = "40"
            for dr in drawings:
                ext = dr.find(f".//{qn(WP_NS, 'extent')}")
                if ext is not None:
                    cur_in = int(ext.attrib.get("cx", "0")) / EMU_PER_INCH
                    # Stretch narrow-ish charts slightly up to 6.1in, cap wide images at MAX_IMG_IN
                    target = min(MAX_IMG_IN, max(cur_in, 5.95)) if cur_in > 3.5 else min(MAX_IMG_IN, cur_in)
                    set_extent_width(dr, target)
            # Prefix next ImageCaption paragraph with "그림 N. " if not already prefixed
            if idx + 1 < len(children) and children[idx + 1].tag == w("p"):
                nxt = children[idx + 1]
                if para_style(nxt) == "ImageCaption":
                    first_t = nxt.find(f".//{w('t')}")
                    if first_t is not None and first_t.text and not first_t.text.startswith("그림 "):
                        first_t.text = f"그림 {fig_num}. {first_t.text}"

    # 3) Code blocks: keep lines together nicely & trim excessive vertical gap between consecutive code lines
    for el in children:
        if el.tag == w("p") and para_style(el) == "SourceCode":
            ppr = get_or_add(el, w("pPr"))
            get_or_add(ppr, w("keepLines"))
            for run in el.findall(f".//{w('r')}"):
                rpr = get_or_add(run, w("rPr"))
                set_rfonts(rpr, FONT_MONO, FONT_MAIN)


def make_header_xml() -> bytes:
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        f'<w:hdr xmlns:w="{W_NS}">'
        "<w:p>"
        "<w:pPr>"
        '<w:jc w:val="right"/>'
        '<w:pBdr><w:bottom w:val="single" w:sz="4" w:space="4" w:color="CBD5E1"/></w:pBdr>'
        '<w:spacing w:before="0" w:after="60"/>'
        "</w:pPr>"
        "<w:r>"
        "<w:rPr>"
        f'<w:rFonts w:ascii="{FONT_MAIN}" w:hAnsi="{FONT_MAIN}" w:eastAsia="{FONT_MAIN}" w:cs="{FONT_MAIN}"/>'
        '<w:color w:val="64748B"/><w:sz w:val="17"/><w:szCs w:val="17"/>'
        "</w:rPr>"
        "<w:t>UNIX시스템프로그래밍 설계과제 최종보고서 — IPC Filter Farm (한국공학대학교 컴퓨터공학부 1팀)</w:t>"
        "</w:r>"
        "</w:p>"
        "</w:hdr>"
    ).encode("utf-8")


def make_footer_xml() -> bytes:
    rpr = (
        "<w:rPr>"
        f'<w:rFonts w:ascii="{FONT_MAIN}" w:hAnsi="{FONT_MAIN}" w:eastAsia="{FONT_MAIN}" w:cs="{FONT_MAIN}"/>'
        '<w:color w:val="475569"/><w:sz w:val="18"/><w:szCs w:val="18"/>'
        "</w:rPr>"
    )
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        f'<w:ftr xmlns:w="{W_NS}">'
        "<w:p>"
        "<w:pPr>"
        '<w:jc w:val="center"/>'
        '<w:pBdr><w:top w:val="single" w:sz="4" w:space="4" w:color="CBD5E1"/></w:pBdr>'
        '<w:spacing w:before="60" w:after="0"/>'
        "</w:pPr>"
        f'<w:r>{rpr}<w:t xml:space="preserve">- </w:t></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="begin"/></w:r>'
        f'<w:r>{rpr}<w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="separate"/></w:r>'
        f'<w:r>{rpr}<w:t>1</w:t></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="end"/></w:r>'
        f'<w:r>{rpr}<w:t xml:space="preserve"> / </w:t></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="begin"/></w:r>'
        f'<w:r>{rpr}<w:instrText xml:space="preserve"> NUMPAGES </w:instrText></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="separate"/></w:r>'
        f'<w:r>{rpr}<w:t>1</w:t></w:r>'
        f'<w:r>{rpr}<w:fldChar w:fldCharType="end"/></w:r>'
        f'<w:r>{rpr}<w:t xml:space="preserve"> -</w:t></w:r>'
        "</w:p>"
        "</w:ftr>"
    ).encode("utf-8")


def wire_page_setup_and_hdr_ftr(
    doc_bytes: bytes, rels_bytes: bytes, ct_bytes: bytes
) -> tuple[bytes, bytes, bytes]:
    doc_root = ET.fromstring(doc_bytes)
    rels_root = ET.fromstring(rels_bytes)
    ct_root = ET.fromstring(ct_bytes)

    # Next available rId
    existing_ids = {
        int(m.group(1))
        for el in rels_root
        if (m := re.match(r"^rId(\d+)$", el.attrib.get("Id", "")))
    }
    next_id = max(existing_ids, default=1) + 1
    hdr_rid = f"rId{next_id}"
    ftr_rid = f"rId{next_id + 1}"

    ET.SubElement(
        rels_root,
        qn(REL_NS, "Relationship"),
        {
            "Id": hdr_rid,
            "Type": "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header",
            "Target": "header1.xml",
        },
    )
    ET.SubElement(
        rels_root,
        qn(REL_NS, "Relationship"),
        {
            "Id": ftr_rid,
            "Type": "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer",
            "Target": "footer1.xml",
        },
    )

    existing_parts = {el.attrib.get("PartName", "") for el in ct_root}
    for part, ctype in (
        ("/word/header1.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"),
        ("/word/footer1.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"),
    ):
        if part not in existing_parts:
            ET.SubElement(ct_root, qn(CT_NS, "Override"), {"PartName": part, "ContentType": ctype})

    body = doc_root.find(w("body"))
    if body is not None:
        sect = body.find(w("sectPr"))
        if sect is None:
            sect = ET.SubElement(body, w("sectPr"))
        for old_tag in (w("headerReference"), w("footerReference"), w("pgSz"), w("pgMar"), w("titlePg")):
            for old in list(sect.findall(old_tag)):
                sect.remove(old)
        sub(sect, w("headerReference"), {w("type"): "default", qn(R_NS, "id"): hdr_rid})
        sub(sect, w("footerReference"), {w("type"): "default", qn(R_NS, "id"): ftr_rid})
        sub(sect, w("pgSz"), {w("w"): str(A4_W), w("h"): str(A4_H)})
        sub(
            sect,
            w("pgMar"),
            {
                w("top"): str(MARGIN),
                w("right"): str(MARGIN),
                w("bottom"): str(MARGIN),
                w("left"): str(MARGIN),
                w("header"): "567",
                w("footer"): "567",
                w("gutter"): "0",
            },
        )
        sub(sect, w("titlePg"))

    style_cover_and_layout(doc_root)

    ET.register_namespace("", REL_NS)
    rels_out = ET.tostring(rels_root, encoding="utf-8", xml_declaration=True)
    ET.register_namespace("", CT_NS)
    ct_out = ET.tostring(ct_root, encoding="utf-8", xml_declaration=True)
    register_namespaces()
    doc_out = ET.tostring(doc_root, encoding="utf-8", xml_declaration=True)
    return doc_out, rels_out, ct_out


def update_core_props(core_bytes: bytes) -> bytes:
    root = ET.fromstring(core_bytes)
    title = get_or_add(root, qn(DC_NS, "title"))
    title.text = "UNIX시스템프로그래밍 설계과제 최종보고서 — IPC Filter Farm"
    creator = get_or_add(root, qn(DC_NS, "creator"))
    creator.text = "한국공학대학교 컴퓨터공학부 1팀 (정상겸, 김준서, 안현빈)"
    subject = get_or_add(root, qn(DC_NS, "subject"))
    subject.text = "멀티클라이언트 이미지 필터 처리 서버의 IPC 예측·구현·검증·개선"
    return ET.tostring(root, encoding="utf-8", xml_declaration=True)


def build_report(src_md: Path, dst_docx: Path) -> None:
    register_namespaces()
    src_md = src_md.resolve()
    dst_docx = dst_docx.resolve()
    dst_docx.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="ipcff-report-") as tmp:
        tmp_dir = Path(tmp)
        lua_path = tmp_dir / "clean_docx.lua"
        lua_path.write_text(LUA_FILTER, encoding="utf-8")
        raw_docx = tmp_dir / "raw.docx"

        help_text = subprocess.run(
            ["pandoc", "--help"], capture_output=True, text=True, check=True
        ).stdout
        hl_flag = (
            "--syntax-highlighting=tango"
            if "--syntax-highlighting" in help_text
            else "--highlight-style=tango"
        )
        cmd = [
            "pandoc",
            src_md.name,
            "--from=markdown+pipe_tables+grid_tables+fenced_code_blocks+backtick_code_blocks+auto_identifiers-smart",
            "--to=docx",
            f"--lua-filter={lua_path}",
            hl_flag,
            "-o",
            str(raw_docx),
        ]
        subprocess.run(cmd, cwd=src_md.parent, check=True)

        styled_docx = tmp_dir / "styled.docx"
        with zipfile.ZipFile(raw_docx, "r") as zin:
            items = {name: zin.read(name) for name in zin.namelist()}

        items["word/styles.xml"] = style_styles_xml(items["word/styles.xml"])
        doc_xml, rels_xml, ct_xml = wire_page_setup_and_hdr_ftr(
            items["word/document.xml"],
            items["word/_rels/document.xml.rels"],
            items["[Content_Types].xml"],
        )
        items["word/document.xml"] = doc_xml
        items["word/_rels/document.xml.rels"] = rels_xml
        items["[Content_Types].xml"] = ct_xml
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
