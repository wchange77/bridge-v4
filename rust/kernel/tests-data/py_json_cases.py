#!/usr/bin/env python3
"""py::json_loads（照 CPython 3.13 的 C 扫描器）的逐值对照：固定的一批加随机拼的、在合法 JSON 上改一个字的，在原版的 json.loads 上跑。写 py_json_cases.json。
装不进 JSON 值的结果（NaN、无穷、单个代理码点、超出 i64/u64 的整数）不收。"""
import json, os, random, sys

HERE = os.path.dirname(os.path.abspath(__file__))
rng = random.Random(20261129)
FIXED = ['', ' ', '{', '{"a"', '{"a":', '{"a":1', '{"a":1,', '{"a":1,}', '[1,]', '[1 2]', '{"a" 1}', '{1:2}', '"abc', '"a\\x"', '"a\\u12"', '"a\nb"', 'tru', 'nul',
         '1 2', '{"a":1}x', '-', '01', '1.', '1e', '[', '[1', '{"a":[1,2}', '{"a":1,"a":2,"b":3,"a":4}', '﻿{}', '[1,\n 2,\n x]', '"\\ud83d\\ude00"', '"\\u00e9\\n\\t\\/"',
         '  {"verb": "出方案", "claims": [{"text": "x", "evidence": []}], "goal_met": true}  ', '-0', '-0.0', '1E5', '1e+5', '1.5e-3', '-12.25', '123456789012345678',
         '[[], {}, [{}], {"a": []}]', '{"a":\t1 ,\r\n"b" :2}', '"\\"', '"\\', '"\\u"', '"\\u12345"', '"\\uzzzz"', '"\\ud800\\u0041"', 'null', 'true', 'false', 'nulll',
         '[null,true,false]', '{"":""}', '"中文\u0001"', '"\x7f"', '1.e5', '.5', '+1', '0x10', '[1,,2]', '{,}', '{"a":1 "b":2}', '[1]]', '{"a"::1}', '[-]', '[-a]', '"\\U0041"']
ALPHA = list('{}[]":, \n\\untrefalsN0123456789-+.Ex中\t\x01I') + ['"a"', 'null', 'true', '1.5', '{"k":', '[', ']']
DOCS = ['{"verb": "补事实", "summary": "一句", "claims": [{"text": "x", "evidence": [{"type": "facts", "host": "u", "line": "disk[C:] used_pct=1"}]}], "need_human": "", "goal_met": false}',
        '[1, -2.5e3, "s\\n\\u4e2d", {"a": [true, false, null]}]', '{"a": {"b": {"c": [1, 2, {"d": "e"}]}}}']
cases = list(FIXED)
for _ in range(2500):
    cases.append("".join(rng.choice(ALPHA) for _ in range(rng.randint(0, 10))))
for _ in range(2500):
    d = list(rng.choice(DOCS))
    for _ in range(rng.randint(1, 2)):
        i = rng.randrange(len(d))
        op = rng.randrange(3)
        if op == 0:
            del d[i]
        elif op == 1:
            d.insert(i, rng.choice(ALPHA))
        else:
            d[i] = rng.choice(ALPHA)
    cases.append("".join(d))
out, seen = [], set()
for s in cases:
    if s in seen:
        continue
    seen.add(s)
    try:
        v = json.loads(s)
    except ValueError as e:
        out.append([s, "err", str(e)])
        continue
    except RecursionError:
        continue
    try:
        dumped = json.dumps(v, ensure_ascii=False, allow_nan=False)
        dumped.encode("utf-8")
    except (ValueError, UnicodeEncodeError):
        continue
    if any(isinstance(x, int) and not isinstance(x, bool) and not -2**63 <= x < 2**64 for x in [v]):
        continue
    out.append([s, "ok", json.loads(dumped)])
with open(os.path.join(HERE, "py_json_cases.json"), "w", encoding="utf-8") as fh:
    json.dump(out, fh, ensure_ascii=False, indent=0)
print(len(out), "条", sum(1 for x in out if x[1] == "err"), "条出错")
