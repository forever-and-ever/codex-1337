#!/usr/bin/env python3
"""Rebuild the membership-only automaton from the pinned public o200k_base.tiktoken asset."""

import argparse
import base64
import hashlib
import sys
from array import array
from pathlib import Path

VOCAB_SHA256 = "446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d"
PACKED_SHA256 = "4c46e07a16554e5bd3ccbdb57c9b4c91f168719b47c7053a0bd4fc78ce28f4dc"


def minimize(vocab):
    trie = [{}]
    accepting = bytearray(1)
    for line in vocab.splitlines():  # Public file is in rank order.
        word, _ = line.split()
        node = 0
        for byte in base64.b64decode(word, validate=True):
            child = trie[node].get(byte)
            if child is None:
                child = len(trie)
                trie[node][byte] = child
                trie.append({})
                accepting.append(0)
            node = child
        accepting[node] = 1

    states, intern = [], {}
    remap = array("I", [0]) * len(trie)
    for node in reversed(range(len(trie))):
        edges = tuple(
            sorted((byte, remap[target]) for byte, target in trie[node].items())
        )
        key = (accepting[node], edges)
        if key not in intern:
            intern[key] = len(states)
            states.append(key)
        remap[node] = intern[key]
    return states, remap[0]


def pack(states, root):
    # Each row has a unique base, so matching the byte certifies an edge belongs to it.
    arena = 1 << 20
    occupied, used = bytearray(arena), bytearray(arena)
    bases = array("I", [0]) * len(states)
    rows = sorted(
        (i for i, (_, edges) in enumerate(states) if edges),
        key=lambda i: -len(states[i][1]),
    )
    hints = {}
    for i in rows:
        keys = [byte for byte, _ in states[i][1]]
        bucket = min(len(keys), 32)
        pos = hints.get(bucket, 1)
        while True:
            pos = occupied.find(b"\0", pos + keys[0]) - keys[0]
            if pos < 1 or pos + 255 >= arena:
                raise ValueError("public automaton exceeded its address arena")
            if not used[pos] and all(not occupied[pos + b] for b in keys):
                break
            pos += 1
        hints[bucket] = pos + 1
        bases[i] = pos
        used[pos] = 1
        for b in keys:
            occupied[pos + b] = 1

    def handle(i):
        return (bases[i] << 1) | states[i][0]

    words = array("I", [0]) * (65536 + max(bases) + 256)
    for a, child in states[root][1]:
        for b, target in states[child][1]:
            words[a + (b << 8)] = handle(target)
    for i in rows:
        for byte, target in states[i][1]:
            words[65536 + bases[i] + byte] = byte | (handle(target) << 8)
    if words.itemsize != 4:
        raise ValueError("requires a 32-bit unsigned int")
    if sys.byteorder != "little":
        words.byteswap()
    return words.tobytes()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vocabulary", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    vocab = args.vocabulary.read_bytes()
    if hashlib.sha256(vocab).hexdigest() != VOCAB_SHA256:
        parser.error("not the pinned o200k vocabulary")
    result = pack(*minimize(vocab))
    if hashlib.sha256(result).hexdigest() != PACKED_SHA256:
        parser.error("automaton differs from the validated public model")
    args.destination.write_bytes(result)


if __name__ == "__main__":
    main()
