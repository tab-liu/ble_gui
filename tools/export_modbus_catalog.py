# -*- coding: utf-8 -*-
"""把协议 Excel 导出成 assets/modbus_catalog.json。仅用于更新内部变量表，运行时不读 Excel。"""

from __future__ import annotations

import json
import sys

SKIP_SHEET_MARKS = ("变更", "汇总信息", "位表示", "位标")


def cell_text(value) -> str:
    if value is None:
        return ""
    if isinstance(value, float) and value.is_integer():
        return str(int(value))
    return str(value).replace("\n", " ").strip()


def parse_addr(text: str):
    if not text:
        return None
    try:
        return int(text)
    except ValueError:
        try:
            f = float(text)
        except ValueError:
            return None
        if f.is_integer() and 0 <= f <= 65535:
            return int(f)
        return None


def skip_sheet(name: str) -> bool:
    n = name.strip()
    if n.lower() == "sheet1":
        return True
    return any(mark in n for mark in SKIP_SHEET_MARKS)


def infer_type(var_name: str, name: str, notes: str) -> str:
    blob = f"{var_name} {name} {notes}".lower()
    if "ascii" in blob or "字符" in blob or "字符串" in blob:
        return "string"
    if "float" in blob or "浮点" in blob:
        return "float"
    return "integer"


def infer_scale(unit: str, notes: str) -> int:
    for text in (unit, notes):
        scale = scale_from_text(text)
        if scale:
            return scale
    return 1


def scale_from_text(text: str):
    s = (text or "").strip()
    i = 0
    while i < len(s):
        if s[i] == "0" and i + 1 < len(s) and s[i + 1] == ".":
            j = i + 2
            decimals = 0
            while j < len(s) and s[j].isdigit():
                decimals += 1
                j += 1
            if 0 < decimals <= 6:
                return 10 ** decimals
        i += 1
    return None


def ascii_register_count(notes: str):
    lower = notes.lower()
    idx = lower.find("ascii")
    if idx < 0:
        return None
    head = notes[:idx]
    digits = []
    seen = False
    for ch in reversed(head):
        if ch.isdigit():
            digits.append(ch)
            seen = True
        elif seen:
            break
    if not digits:
        return None
    n = int("".join(reversed(digits)))
    if n <= 0:
        return None
    return max(1, (n + 1) // 2)


def apply_inferred(var: dict) -> None:
    n = ascii_register_count(var["notes"])
    if n and var["count"] < n:
        var["count"] = n
    var["value_type"] = infer_type(var["var_name"], var["name"], var["notes"])
    var["scale"] = infer_scale(var["unit"], var["notes"])


def make_var(sheet, section, start, var_name, reg_name, unit, notes) -> dict:
    name = reg_name or var_name
    var = {
        "category": sheet.strip(),
        "section": section.strip(),
        "start": start,
        "count": 1,
        "var_name": var_name,
        "name": name,
        "value_type": "integer",
        "scale": 1,
        "unit": unit,
        "notes": notes,
    }
    apply_inferred(var)
    return var


def parse_sheet(sheet: str, rows) -> list:
    vars_ = []
    section = ""
    current = None

    def flush():
        nonlocal current
        if current is not None:
            apply_inferred(current)
            vars_.append(current)
            current = None

    for row in rows:
        cells = list(row) + [None] * 7
        addr_text = cell_text(cells[1])
        if not addr_text:
            title = next((cell_text(c) for c in cells if cell_text(c)), "")
            if title and parse_addr(title) is None and title != "地址":
                flush()
                section = title
            continue
        if addr_text == "地址" or "协议版本" in addr_text:
            continue
        addr = parse_addr(addr_text)
        if addr is None:
            if addr_text != "地址":
                flush()
                section = addr_text
            continue
        var_name = cell_text(cells[2])
        reg_name = cell_text(cells[3])
        unit = cell_text(cells[5])
        notes = cell_text(cells[6])
        named = bool(var_name or reg_name)
        if named:
            flush()
            current = make_var(sheet, section, addr, var_name, reg_name, unit, notes)
            continue
        if current is not None and addr == current["start"] + current["count"]:
            current["count"] += 1
            if not current["notes"] and notes:
                current["notes"] = notes
            apply_inferred(current)
    flush()
    return vars_


def strip_lo_hi(name: str) -> str:
    s = name.strip()
    for suffix in ("低16bit", "高16bit", "低16Bit", "高16Bit", "_L", "_H", "Lo", "Hi", "LO", "HI", "Low", "High"):
        if s.endswith(suffix):
            s = s[: -len(suffix)].strip()
    return s


def is_lo(var) -> bool:
    return (
        var["var_name"].endswith(("Lo", "LO", "_L", "Low"))
        or "低16" in var["name"]
        or var["name"].endswith(("_L", "低"))
    )


def is_hi(var) -> bool:
    return (
        var["var_name"].endswith(("Hi", "HI", "_H", "High"))
        or "高16" in var["name"]
        or var["name"].endswith(("_H", "高"))
    )


def merge_lo_hi(vars_):
    out = []
    i = 0
    while i < len(vars_):
        cur = vars_[i]
        if (
            cur["count"] == 1
            and is_lo(cur)
            and i + 1 < len(vars_)
            and vars_[i + 1]["count"] == 1
            and vars_[i + 1]["start"] == cur["start"] + 1
            and vars_[i + 1]["category"] == cur["category"]
            and is_hi(vars_[i + 1])
            and strip_lo_hi(cur["var_name"])
            and strip_lo_hi(cur["var_name"]).lower() == strip_lo_hi(vars_[i + 1]["var_name"]).lower()
        ):
            hi = vars_[i + 1]
            merged = dict(cur)
            merged["count"] = 2
            merged["var_name"] = strip_lo_hi(cur["var_name"])
            merged["name"] = strip_lo_hi(cur["name"])
            if not merged["notes"]:
                merged["notes"] = hi["notes"]
            apply_inferred(merged)
            out.append(merged)
            i += 2
            continue
        out.append(cur)
        i += 1
    return out


def export_catalog(path: str) -> list:
    try:
        import openpyxl
    except ImportError as exc:
        raise SystemExit("需要 openpyxl 才能读取协议表") from exc
    wb = openpyxl.load_workbook(path, read_only=True, data_only=True)
    vars_ = []
    for name in wb.sheetnames:
        if skip_sheet(name):
            continue
        vars_.extend(parse_sheet(name, wb[name].iter_rows(values_only=True)))
    wb.close()
    vars_.sort(key=lambda v: (v["start"], v["category"]))
    return merge_lo_hi(vars_)


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit("usage: export_modbus_catalog.py <xlsx>")
    vars_ = export_catalog(sys.argv[1])
    json.dump(vars_, sys.stdout, ensure_ascii=False)


if __name__ == "__main__":
    main()
