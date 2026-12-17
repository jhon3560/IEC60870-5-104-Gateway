#!/usr/bin/env python3
"""Audit 文档一致性检查（SCADA）.

检查 docs/audit/ 台账：必需文件、占位符、风险 ID 唯一/引用闭合、签字/到期字段、
相对链接存在、威胁模型/矩阵关键章节；可在本地与 CI 运行（仅标准库）。
"""
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PREFIX = "SCADA"
REQUIRED = [
    "docs/AUDIT_SOP.md",
    "docs/audit/AUDIT_STATUS.md",
    "docs/audit/ACCEPTED_RISKS.md",
    "docs/audit/THREAT_MODEL.md",
    "docs/audit/CONFORMANCE_MATRIX.md",
]
errors = []
warnings = []


def fail(msg):
    errors.append(msg)


def read(rel):
    path = os.path.join(ROOT, rel)
    if not os.path.isfile(path):
        fail(f"缺少文件: {rel}")
        return ""
    return open(path, encoding="utf-8").read()


def main():
    texts = {rel: read(rel) for rel in REQUIRED}

    # 1) placeholders
    for rel, text in texts.items():
        for pat in ("__STATS__", "__TODO__", "TODO:", "TBD"):
            if pat in text:
                fail(f"{rel} 含未替换占位符 {pat!r}")

    # 2) risk IDs unique + rows have expiry + signoff
    risk_text = texts["docs/audit/ACCEPTED_RISKS.md"]
    risk_ids = re.findall(rf"^\|\s*({PREFIX}-R\d+)\s*\|", risk_text, re.M)
    if not risk_ids:
        fail("ACCEPTED_RISKS.md 未找到 SCADA-Rxx 行")
    dup = sorted({x for x in risk_ids if risk_ids.count(x) > 1})
    if dup:
        fail(f"ACCEPTED_RISKS.md 风险 ID 重复: {dup}")
    for line in risk_text.splitlines():
        if not re.match(rf"^\|\s*{PREFIX}-R\d+\s*\|", line):
            continue
        rid = line.split("|")[1].strip()
        cols = [c.strip() for c in line.strip().strip("|").split("|")]
        if len(cols) < 8:
            fail(f"{rid} 列数不足（需含关联/风险/处置/缓解/Owner/到期/签字）: {len(cols)}")
            continue
        if not re.search(r"\d{4}-\d{2}-\d{2}|发布前", cols[-2]):
            fail(f"{rid} 缺少可复审到期日期（或'发布前'）: {cols[-2]!r}")
        if not re.search(r"待签|待验收", cols[-1]):
            fail(f"{rid} 签字/验收栏需明确为待签或待验收: {cols[-1]!r}")

    # 3) references Rxx in audit docs must resolve
    ref_docs = [
        "docs/audit/AUDIT_STATUS.md",
        "docs/audit/THREAT_MODEL.md",
        "docs/audit/CONFORMANCE_MATRIX.md",
    ]
    refs = set()
    for rel in ref_docs:
        for m in re.findall(r"\bR(\d{2})\b", texts[rel]):
            refs.add(f"{PREFIX}-R{m}")
    missing = sorted(refs - set(risk_ids))
    if missing:
        fail(f"风险引用未在 ACCEPTED_RISKS.md 登记: {missing}")

    # 4) key sections / tokens
    tm = texts["docs/audit/THREAT_MODEL.md"]
    for token in ("资产", "信任边界", "T-01", "STRIDE", "IEC 62443", "ACCEPTED_RISKS"):
        if token not in tm:
            fail(f"THREAT_MODEL.md 缺少关键内容: {token}")
    cm = texts["docs/audit/CONFORMANCE_MATRIX.md"]
    for token in ("Verified", "Partial", "Not tested", "N/A", "Accepted"):
        if token not in cm:
            fail(f"CONFORMANCE_MATRIX.md 缺少状态口径: {token}")
    st = texts["docs/audit/AUDIT_STATUS.md"]
    for token in ("Open High", "Delta", "ACCEPTED_RISKS"):
        if token not in st:
            fail(f"AUDIT_STATUS.md 缺少关键内容: {token}")
    if not re.search(r"Open High[^\n]{0,30}(0|零)|开放高危[^\n]{0,20}(0|零)", st):
        fail("AUDIT_STATUS.md 未明确 Open High=0")

    # 5) relative markdown links in audit docs resolve
    link_count = 0
    for rel, text in texts.items():
        base = os.path.dirname(rel)
        for target in re.findall(r"\]\(([^)]+)\)", text):
            target = target.strip().split(" ")[0]
            if target.startswith(("http://", "https://", "#", "mailto:")):
                continue
            target = target.split("#", 1)[0]
            if not target:
                continue
            link_count += 1
            resolved = os.path.normpath(os.path.join(ROOT, base, target))
            if not os.path.exists(resolved):
                fail(f"{rel} 链接不存在: {target}")

    # 6) status table sanity: non-empty + counts
    status_rows = 0
    for line in st.splitlines():
        if line.startswith("| ") and not line.startswith("| ID ") and not line.startswith("|---"):
            cols = [c.strip() for c in line.strip("|").split("|")]
            if len(cols) >= 4 and ("Resolved" in cols[3] or "Accepted" in cols[3] or "Outdated" in cols[3] or "Field" in cols[3] or "Open" in cols[3]):
                status_rows += 1
    if status_rows < 20:
        fail(f"AUDIT_STATUS.md 状态行过少（{status_rows}），疑似未填实际台账")

    print(f"[audit-docs] {ROOT}")
    print(f"[audit-docs] risk rows={len(risk_ids)} unique, status rows={status_rows}, risk refs={len(refs)}, links checked={link_count}")
    for w in warnings:
        print(f"[warn] {w}")
    if errors:
        for e in errors:
            print(f"[FAIL] {e}", file=sys.stderr)
        print(f"[audit-docs] FAILED: {len(errors)} error(s)", file=sys.stderr)
        return 1
    print("[audit-docs] OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
