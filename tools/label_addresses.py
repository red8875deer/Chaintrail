"""Address validation shared by the label import tools (standard library only).

Mirrors `ct_core::Address::parse`, so a pack that the tools write also loads in the app:
Bitcoin (Base58Check P2PKH/P2SH, bech32/bech32m), Ethereum (0x + 40 hex; a mixed-case
address must match its EIP-55 checksum; stored lowercase) and Tron (Base58Check, version
byte 0x41).

Run the tools with `python3 -B` so no bytecode cache is written next to them.
"""

import hashlib

B58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"


def b58check(s):
    """Payload of a Base58Check string (version byte included), or None."""
    n = 0
    for c in s:
        if c not in B58:
            return None
        n = n * 58 + B58.index(c)
    raw = n.to_bytes((n.bit_length() + 7) // 8, "big")
    raw = b"\x00" * (len(s) - len(s.lstrip("1"))) + raw
    if len(raw) < 5:
        return None
    body, check = raw[:-4], raw[-4:]
    if hashlib.sha256(hashlib.sha256(body).digest()).digest()[:4] != check:
        return None
    return body


BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"


def _bech32_polymod(values):
    gen = [0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3]
    chk = 1
    for v in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ v
        for i in range(5):
            chk ^= gen[i] if ((top >> i) & 1) else 0
    return chk


def segwit_ok(addr):
    a = addr.lower()
    if addr != a and addr != addr.upper():
        return False
    if not a.startswith("bc1") or len(a) > 90:
        return False
    data = a[3:]
    if any(c not in BECH32 for c in data) or len(data) < 7:
        return False
    vals = [BECH32.index(c) for c in data]
    hrp = [ord(c) >> 5 for c in "bc"] + [0] + [ord(c) & 31 for c in "bc"]
    const = _bech32_polymod(hrp + vals)
    version = vals[0]
    if version == 0 and const != 1:
        return False
    if version > 0 and const != 0x2BC830A3:
        return False
    # Convert 5-bit groups to bytes to check the program length.
    acc, bits, prog = 0, 0, []
    for v in vals[1:-6]:
        acc = (acc << 5) | v
        bits += 5
        while bits >= 8:
            bits -= 8
            prog.append((acc >> bits) & 0xFF)
    if bits >= 5 or (acc & ((1 << bits) - 1)):
        return False
    if not 2 <= len(prog) <= 40 or version > 16:
        return False
    return version != 0 or len(prog) in (20, 32)


# ---- Keccak-256 (the pre-standard SHA-3 that Ethereum uses; hashlib.sha3_256 differs) ----

_RC = [
    0x0000000000000001, 0x0000000000008082, 0x800000000000808A, 0x8000000080008000,
    0x000000000000808B, 0x0000000080000001, 0x8000000080008081, 0x8000000000008009,
    0x000000000000008A, 0x0000000000000088, 0x0000000080008009, 0x000000008000000A,
    0x000000008000808B, 0x800000000000008B, 0x8000000000008089, 0x8000000000008003,
    0x8000000000008002, 0x8000000000000080, 0x000000000000800A, 0x800000008000000A,
    0x8000000080008081, 0x8000000000008080, 0x0000000080000001, 0x8000000080008008,
]
_ROT = [[0, 36, 3, 41, 18], [1, 44, 10, 45, 2], [62, 6, 43, 15, 61], [28, 55, 25, 21, 56],
        [27, 20, 39, 8, 14]]
_M64 = (1 << 64) - 1


def _keccak_f(a):
    for rc in _RC:
        c = [a[x][0] ^ a[x][1] ^ a[x][2] ^ a[x][3] ^ a[x][4] for x in range(5)]
        d = [c[(x - 1) % 5] ^ (((c[(x + 1) % 5] << 1) | (c[(x + 1) % 5] >> 63)) & _M64)
             for x in range(5)]
        a = [[a[x][y] ^ d[x] for y in range(5)] for x in range(5)]
        b = [[0] * 5 for _ in range(5)]
        for x in range(5):
            for y in range(5):
                r = _ROT[x][y]
                v = a[x][y]
                b[y][(2 * x + 3 * y) % 5] = ((v << r) | (v >> (64 - r))) & _M64 if r else v
        a = [[b[x][y] ^ ((~b[(x + 1) % 5][y]) & b[(x + 2) % 5][y]) for y in range(5)]
             for x in range(5)]
        a[0][0] ^= rc
    return a


def keccak256(data):
    rate = 136
    data = bytearray(data) + b"\x01" + b"\x00" * ((-len(data) - 2) % rate) + b"\x80"
    a = [[0] * 5 for _ in range(5)]
    for off in range(0, len(data), rate):
        block = data[off:off + rate]
        for i in range(rate // 8):
            a[i % 5][i // 5] ^= int.from_bytes(block[8 * i:8 * i + 8], "little")
        a = _keccak_f(a)
    return b"".join(a[i % 5][i // 5].to_bytes(8, "little") for i in range(4))


def eip55(body):
    """EIP-55 mixed-case form of a 40-hex-character body (no 0x)."""
    lower = body.lower()
    h = keccak256(lower.encode()).hex()
    return "".join(c.upper() if c.isalpha() and int(h[i], 16) >= 8 else c
                   for i, c in enumerate(lower))


def ethereum(addr):
    """Normalised (lowercase) Ethereum address, or None if invalid (bad EIP-55 included)."""
    a = addr.strip()
    if not a.startswith(("0x", "0X")):
        return None
    body = a[2:]
    if len(body) != 40 or any(c not in "0123456789abcdefABCDEF" for c in body):
        return None
    if body != body.lower() and body != body.upper() and eip55(body) != body:
        return None
    return "0x" + body.lower()


def tron(addr):
    a = addr.strip()
    b = b58check(a) if a.startswith("T") else None
    return a if b is not None and len(b) == 21 and b[0] == 0x41 else None


def bitcoin(addr):
    a = addr.strip()
    if a.lower().startswith("bc1"):
        return a.lower() if segwit_ok(a) else None
    b = b58check(a)
    return a if b is not None and len(b) == 21 and b[0] in (0x00, 0x05) else None


def classify(addr):
    """Return (chain, normalised address) by format, or None."""
    a = addr.strip()
    if a.startswith(("0x", "0X")):
        n = ethereum(a)
        return ("ethereum", n) if n else None
    if a.startswith("T"):
        n = tron(a)
        return ("tron", n) if n else None
    n = bitcoin(a)
    return ("bitcoin", n) if n else None


def tron_to_hex(addr):
    """20-byte hex body (no prefix) of a valid Tron address."""
    b = b58check(addr)
    return b[1:].hex()


def _self_test():
    assert keccak256(b"").hex() == (
        "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470")
    # EIP-55 examples from the specification.
    for good in ("5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
                 "fB6916095ca1df60bB79Ce92cE3Ea74c37c5d359"):
        assert ethereum("0x" + good) == "0x" + good.lower()
    assert ethereum("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAeD") is None
    assert tron("TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t")
    assert tron("TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6u") is None


_self_test()
