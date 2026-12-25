"""Reference answers of round 14's reading, for the parity test `round14` (crates/guard/tests/parity.rs).

Run with candid-profile's guard directory (packages/profile-router/guard) as the first argument:

    python3 crates/guard/tests/round14_fixtures.py <candid-profile>/packages/profile-router/guard \\
        crates/guard/tests/data/round14.jsonl

It reads only what that repository keeps: release-round14/parity.json, the 300 requests of round 14's fresh test
set with the guard's own answer for each (from PyTorch, at the release threshold), and rule20.py, which reads a
request as the wallet now does: rule13.py's note and repeat words, rule14.py's narrower "says_not_to", and rule20's
memo rule. One JSON object per line, as in checks.jsonl:

- {"kind": "request", "request", "want"}: the request rule's flags;
- {"kind": "compare", "request", "guard", "context", "pairs": [{"proposal", "want"}]}: the comparator on the
  guard's answer, in a wallet with no accounts, against a proposal with no memo and, where the guard marked a memo,
  one whose memo is the marked words. Only the memo and the flags are read here; checks.jsonl holds the other fields.

Standard library.
"""

import json
import sys
from pathlib import Path


def main() -> None:
    guard, out = Path(sys.argv[1]), Path(sys.argv[2])
    sys.path.insert(0, str(guard))
    import rule20  # noqa: E402 (reads the request as round 14 does, and patches the comparator's flags)

    cases = json.loads((guard / "release-round14" / "parity.json").read_text(encoding="utf-8"))["cases"]
    context = {"accounts": [], "tokens": []}
    with open(out, "w", encoding="utf-8") as f:
        def write(obj: dict) -> None:
            f.write(json.dumps(obj, ensure_ascii=False, separators=(",", ":")) + "\n")

        for case in cases:
            request, answer = case["request"], case["output"]
            memos = [""]
            if "memo" in answer["spans"]:
                a, b = answer["spans"]["memo"]
                memos.append(request[a:b].encode().hex())
            proposals = [{"from": 0, "asset": None, "to": "", "amount": "0", "fee": None, "memo": memo}
                         for memo in memos]
            write({"kind": "compare", "request": request, "guard": answer, "context": context,
                   "pairs": [{"proposal": p, "want": rule20.compare(answer, request, context, p)} for p in proposals]})
        for case in cases:
            write({"kind": "request", "request": case["request"], "want": rule20.request_flags(case["request"])})
    print(json.dumps({"cases": len(cases)}))


if __name__ == "__main__":
    main()
