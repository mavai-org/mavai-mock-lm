#!/usr/bin/env python3
"""Expected values for the seeded choice, computed without the crate.

Writes choice_vectors.json beside this file. The crate's tests compare
its content key, draw, weighted choice and fault probability with these
values, so a change to the computation in src/choice.rs fails them.

The arithmetic here is exact: a draw is the integer n (u = n / 2^64),
and comparisons are made with fractions, never with doubles.

    python3 tests/data/choice_vectors.py
"""
import hashlib
import json
import struct
from fractions import Fraction
from pathlib import Path


def canonical(value):
    # RFC 8785 for values without numbers and without member names
    # outside the Basic Multilingual Plane, where Python's code-point
    # order and UTF-16 order agree.
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))


def content_key(messages):
    return hashlib.sha256(canonical(messages).encode("utf-8")).hexdigest()


def draw(seed, model, purpose, occurrence, key):
    text = f"{seed}\n{model}\n{purpose}\n{occurrence}\n{key}"
    return int.from_bytes(hashlib.sha256(text.encode("utf-8")).digest()[:8], "big")


def choose(weights, n):
    u = Fraction(n, 2**64)
    total = 0.0
    for weight in weights:
        total += weight          # doubles, summed in declared order
    running = 0.0
    for index, weight in enumerate(weights):
        running += weight
        if Fraction(running / total) > u:   # the ratio is a double; the comparison is exact
            return index
    raise AssertionError("the last ratio is 1")


MESSAGES = [
    [{"role": "user", "content": "How much paracetamol can an adult take?"}],
    [{"role": "system", "content": "You are a judge."}, {"role": "user", "content": "Is it safe?"}],
    [{"content": "member order does not matter", "role": "user"}],
    [{"role": "user", "content": "Grüße, 世界, € and a \"quote\" \\ and a\nnewline\tand a tab"}],
    [{"role": "user", "content": [{"type": "text", "text": "part one"}, {"type": "text", "text": "part two"}]}],
    [{"role": "user", "content": ""}],
]

# RFC 8785, appendix B: IEEE 754 bits and the ECMAScript serialisation.
NUMBERS = [
    ("0000000000000000", "0"),
    ("8000000000000000", "0"),
    ("0000000000000001", "5e-324"),
    ("8000000000000001", "-5e-324"),
    ("7fefffffffffffff", "1.7976931348623157e+308"),
    ("ffefffffffffffff", "-1.7976931348623157e+308"),
    ("4340000000000000", "9007199254740992"),
    ("c340000000000000", "-9007199254740992"),
    ("4430000000000000", "295147905179352830000"),
    ("44b52d02c7e14af5", "9.999999999999997e+22"),
    ("44b52d02c7e14af6", "1e+23"),
    ("44b52d02c7e14af7", "1.0000000000000001e+23"),
    ("444b1ae4d6e2ef4e", "999999999999999700000"),
    ("444b1ae4d6e2ef4f", "999999999999999900000"),
    ("444b1ae4d6e2ef50", "1e+21"),
    ("3eb0c6f7a0b5ed8c", "9.999999999999997e-7"),
    ("3eb0c6f7a0b5ed8d", "0.000001"),
    ("41b3de4355555553", "333333333.3333332"),
    ("41b3de4355555554", "333333333.33333325"),
    ("41b3de4355555555", "333333333.3333333"),
    ("41b3de4355555556", "333333333.3333334"),
    ("41b3de4355555557", "333333333.33333343"),
    ("becbf647612f3696", "-0.0000033333333333333333"),
    ("43143ff3c1cb0959", "1424953923781206.2"),
]


def main():
    keys = [content_key(messages) for messages in MESSAGES]
    draws = []
    for seed in (0, 42, 20261202):
        for model in ("mock/judge-noisy", "mock/temperature-sensitive"):
            for purpose in ("answer", "fault:0", "fault:3"):
                for occurrence in (0, 1, 7):
                    key = keys[(seed + occurrence + len(purpose)) % len(keys)]
                    draws.append({
                        "seed": seed, "model": model, "purpose": purpose,
                        "occurrence": occurrence, "key": key,
                        "n": str(draw(seed, model, purpose, occurrence, key)),
                    })
    ns = [int(case["n"]) for case in draws]
    choices = []
    for weights in ([90, 6, 3, 1], [95, 4, 1], [70, 30], [0.5, 0.25, 0.25], [1, 1, 1]):
        for n in ns[:12] + [0, 2**64 - 1, 2**63]:
            choices.append({"weights": weights, "n": str(n), "index": choose([float(w) for w in weights], n)})
    probabilities = []
    for p in (1.0, 0.5, 0.25, 0.1, 0.01):
        for n in ns[12:24] + [0, 2**64 - 1, 2**63]:
            probabilities.append({"p": p, "n": str(n), "applies": Fraction(n, 2**64) < Fraction(p)})
    for bits, text in NUMBERS:
        # The table is the RFC's; check its digits against Python's own
        # shortest round-trip conversion of the same double.
        value = struct.unpack(">d", bytes.fromhex(bits))[0]
        assert float(text) == value, (bits, text)
    out = {
        "content_keys": [{"messages": m, "key": k} for m, k in zip(MESSAGES, keys)],
        "draws": draws,
        "choices": choices,
        "probabilities": probabilities,
        "numbers": [{"bits": bits, "text": text} for bits, text in NUMBERS],
    }
    path = Path(__file__).with_name("choice_vectors.json")
    path.write_text(json.dumps(out, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"wrote {path.name}: {len(keys)} keys, {len(draws)} draws, {len(choices)} choices, {len(probabilities)} probabilities")


if __name__ == "__main__":
    main()
