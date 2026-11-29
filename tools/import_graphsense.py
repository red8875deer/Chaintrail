#!/usr/bin/env python3
"""Convert an allowlisted subset of GraphSense TagPacks into ChainTrail label packs.

Usage:
    git clone --depth 1 https://github.com/graphsense/graphsense-tagpacks /tmp/gs
    python3 -B tools/import_graphsense.py /tmp/gs data/labels

Only packs listed in PACKS are imported. Each one was reviewed for where its data comes
from (docs/DATA_SOURCES.md): governments, the entity itself, or published research.
Packs derived from sites whose terms forbid reuse (e.g. explorer label pages) are listed in
EXCLUDED with the reason. The tool also writes its section of data/labels/SOURCES.md.

Requires PyYAML. Addresses are validated (checksums included, EIP-55 for mixed-case
Ethereum addresses; see tools/label_addresses.py); invalid ones are skipped and reported.
Only Bitcoin, Ethereum and Tron addresses are kept. Tags and addresses a review found to be
wrong (e.g. an exchange's Ethereum Classic wallet listed with currency ETH, or a testnet
contract) are skipped per pack (`skip_labels`, `drop`) and listed in SOURCES.md.
"""

import fnmatch
import glob
import json
import os
import re
import subprocess
import sys

import yaml

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from label_addresses import classify  # noqa: E402

GRAPHSENSE_REPO = "https://github.com/graphsense/graphsense-tagpacks"
VIA = "GraphSense TagPacks (MIT licence), " + GRAPHSENSE_REPO

# GraphSense confidence levels -> ours.
CONFIDENCE = {
    "ownership": "high",
    "authority_data": "high",
    "service_data": "high",
    "ledger_immanent": "high",
    "forensic": "medium",
    "web_crawl": "low",
    "untrusted_transaction": "low",
    None: "medium",
}

# GraphSense categories -> ours.
CATEGORY = {
    "exchange": "exchange",
    "mixing_service": "mixer",
    "coinjoin": "mixer",
    "miner": "mining_pool",
    "market": "darknet",
    "defi": "defi",
    "defi_lending": "defi",
    "defi_dex": "dex",
    "defi_bridge": "bridge",
    "bridge": "bridge",
    "gambling": "gambling",
    "wallet_service": "wallet_service",
    "payment_processor": "payment_processor",
    "service": "unknown_service",
    "user": "individual",
}

# GraphSense abuse types -> ours. Abuse wins over category: it says what the address did.
ABUSE = {
    "ransomware": "ransomware",
    "scam": "scam",
    "phishing": "scam",
    "ponzi_scheme": "scam",
    "sextortion": "scam",
    "service_hack": "hack",
    "hack": "hack",
    "terrorism": "terrorist_financing",
    "sanction": "sanctioned",
}

DEFI_REVIEW = {
    "defi-protocols_instadapp.yaml": dict(skip_labels=(
        r"^instadapp_polygon[-_]",
        "InstaDapp's \"polygon\" contracts are Polygon deployments: no code on Ethereum, or a "
        "different contract at the same address")),
    "defi-protocols_sushiswap.yaml": dict(drop={
        a: "listed as a SushiSwap Furo router, but no code or activity on Ethereum"
        for a in ("0xf30cf8d373d78d7964a2f7793b730bf7ae0970a8", "0x312a8e33d78d3ab79e62971e86e5e8c9c5e28d64")}),
}

# Reviewed packs. Optional keys: entity (fixed entity name; the GraphSense label becomes
# the note), category / confidence (overrides), label_category (per-label override),
# title, description_note (appended to the pack description), skip_labels ((regex, reason):
# tags whose GraphSense label matches are skipped) and drop ({address: reason}). Skips and
# drops come from a review against the chain (2026-11-28: Ethereum JSON-RPC eth_getCode,
# nonce, balance and token transfers) and are listed in SOURCES.md.
PACKS = [
    # Exchanges' own published reserve wallet lists.
    dict(file="exchange-wallets-bitfinexcom.yaml", id="gs-bitfinex-reserves", entity="Bitfinex",
         skip_labels=(r"Ethereum Classic|\(Polygon\)",
                      "Bitfinex lists these as Ethereum Classic or Polygon wallets (the ETC ones were "
                      "never used on Ethereum; the Polygon one is also listed as the ETH hot wallet)")),
    dict(file="exchange-wallets-okx.yaml", id="gs-okx-reserves", entity="OKX"),
    dict(file="exchange-wallets-huobi.yaml", id="gs-huobi-reserves", entity="Huobi (HTX)"),
    dict(file="exchange-wallets-binance.yaml", id="gs-binance-reserves", entity="Binance"),
    # Listed as USDT/USDC reserves without naming the network, and never used on Ethereum
    # (no transactions, no token transfers other than an unsolicited airdrop, no balance;
    # checked 2026-11-28 with Ethereum JSON-RPC and Blockscout): so on another EVM chain.
    dict(file="exchange-wallets-kucoin.yaml", id="gs-kucoin-reserves", entity="KuCoin",
         drop={a: "listed for USDT/USDC without the network; never used on Ethereum (checked 2026-11-28)"
               for a in ("0x2a8c8b09bd77c13980495a959b26c1305166a57f",
                         "0xf3f094484ec6901ffc9681bcb808b96bafd0b8a8",
                         "0xa3f45e619ce3aae2fa5f8244439a66b203b78bcc",
                         "0xebb8ea128bbdff9a1780a4902a9380022371d466")}),
    dict(file="exchange-wallets-bybit.yaml", id="gs-bybit-reserves", entity="Bybit"),
    dict(file="exchange-wallets-deribit.yaml", id="gs-deribit-reserves", entity="Deribit"),
    dict(file="exchange-wallets-cryptocom.yaml", id="gs-cryptocom-reserves", entity="Crypto.com"),
    dict(file="service-wallets-checksig.yaml", id="gs-checksig-reserves", entity="Checksig"),
    # Binance addresses identified from the 2019 hack (news report): medium.
    dict(file="binance.yaml", id="gs-binance-2019", entity="Binance", confidence="medium"),
    # Mixers and swap services.
    dict(file="mixing_fc2021.yaml", id="gs-mixers-fc2021"),
    dict(file="wasabi_collector.yaml", id="gs-wasabi-fees",
         entity="Wasabi Wallet CoinJoin coordinator (fee address)", category="mixer"),
    dict(file="blender_io.yaml", id="gs-blender-io", entity="Blender.io"),
    dict(file="sinbad_io.yaml", id="gs-sinbad-io", entity="Sinbad.io"),
    dict(file="tornado_cash.yaml", id="gs-tornado-cash", entity="Tornado Cash",
         description_note="OFAC designated Tornado Cash on 2022-08-08 (redesignated 2022-11-08) "
         "and removed it from the SDN list on 2025-03-21; the addresses are labelled as Tornado "
         "Cash contracts (mixer), not as sanctioned. See also the tornado-cash-pools pack."),
    # SideShift is an instant swap service, not a mixer.
    dict(file="interpol-real_services.yaml", id="gs-interpol-services",
         label_category={"sideshift.ai": "swap_service"}),
    # Darknet markets.
    dict(file="hydra.yaml", id="gs-hydra-market", entity="Hydra Market"),
    # Ransomware.
    dict(file="ransomwhere.yaml", id="gs-ransomwhere"),
    dict(file="ransomware.yaml", id="gs-ransomware-2019"),
    # Hacks and thefts.
    dict(file="binance_hack.yaml", id="gs-binance-hack-2019", entity="Binance hack (2019) attacker"),
    dict(file="lazarus.yaml", id="gs-lazarus-ofac", entity="Lazarus Group (DPRK)", category="hack"),
    dict(file="lazarus2.yaml", id="gs-lazarus-fbi", entity="Lazarus Group (DPRK)", category="hack"),
    dict(file="ronin_bridge.yaml", id="gs-ronin-exploit", category="hack"),
    dict(file="africrypt-hack.yaml", id="gs-africrypt"),
    # Scams.
    dict(file="twitter_hack_scam.yaml", id="gs-twitter-hack-2020", entity="Twitter hack scam (2020)"),
    dict(file="electrum_phishing.yaml", id="gs-electrum-phishing"),
    dict(file="ponzi_scheme.yaml", id="gs-ponzi-schemes"),
    dict(file="plustoken.yaml", id="gs-plustoken", entity="PlusToken"),
    # Terrorist financing (DOJ forfeiture complaint).
    dict(file="aft-alqaeda-forfeit_vc.yaml", id="gs-alqaeda-forfeiture",
         entity="Al-Qaeda campaign (DOJ forfeiture)"),
    # Mining pools (published research dataset).
    dict(file="miners.yaml", id="gs-mining-pools"),
    dict(file="miners_additional.yaml", id="gs-mining-pools-2020"),
    # DeFi protocol contracts (published research dataset and official documentation).
    dict(file="defi-protocols-csh.yaml", id="gs-defi-protocols",
         skip_labels=(r"^dydx_.*42$|^instadapp_polygon[-_]",
                      "dYdX contracts with suffix 42 are Kovan testnet deployments and InstaDapp's "
                      "\"polygon\" contracts are Polygon deployments: no code on Ethereum, or a "
                      "different contract at the same address"),
         drop={"0x0000000000000000000000000000000000000000":
               "the zero address (labelled maker_FAUCET) is where tokens are minted from and burnt to",
               "0x40c0c2c565335fa9c4235ac8e1cbfe2c97bac13a":
               "labelled as a Compound interest rate model, but no code or activity on Ethereum"}),
] + [
    dict(file=os.path.join("defi_updated", f), id="gs-" + f[:-5].replace("_", "-").replace("defi-protocols-", "defi-"),
         **DEFI_REVIEW.get(f, {}))
    for f in [
        "defi-protocols_uniswap.yaml",
        "defi-protocols_uniswap_pools.yaml",
        "defi-protocols_aave.yaml",
        "defi-protocols_synthetix.yaml",
        "defi-protocols_instadapp.yaml",  # skip_labels below
        "defi-protocols_compound.yaml",
        "defi-protocols_sushiswap.yaml",
        "defi-protocols_curve.yaml",
        "defi-protocols_1inch.yaml",
    ]
]

EXCLUDED = {
    "etherscan-label-word-cloud.yaml": "derived from Etherscan labels; Etherscan's terms forbid reuse",
    "etherscan-wordcloud-*.yaml": "derived from Etherscan labels; Etherscan's terms forbid reuse",
    "defi-fraud-masterthesis.yaml": "mostly derived from Etherscan labels",
    "richest_addresses.yaml": "third-party rich list (bitinfocharts), not the entity's own data",
    "chaininfo.yaml": "third-party rich list, not the entity's own data",
    "walletexplorer.yaml": "third-party explorer attributions; terms not yet reviewed",
    "hacks.yaml": "forum and gist sources (web crawl); quality not yet reviewed",
    "exchange-wallets-swissborg.yaml": "taken from a third-party analytics site",
    "BITB_etf.yaml": "news report about a third party",
    "exchange-wallets-bitmex_*.yaml": "336k addresses; too large to embed for now (planned: separate download)",
    "samourai.yaml": "36k CoinJoin participant addresses; CoinJoin transactions are detected by heuristics instead",
    "sextortion_*.yaml": "70k addresses; licence of the original IOC lists not yet reviewed",
    "etherscamdb_tagpack.yaml": "CryptoScamDB data (cryptoscamdb.org, CryptoScamDB/blacklist) has no licence or terms; single user reports",
    "usdt_blacklist.yaml": "a freeze by the issuer says nothing about the owner (no matching category; would stop traces); planned as a flag from Tether contract events",
    "aidecisions_ofac.yaml": "superseded by our own import of the official OFAC list",
    "ofac.yaml": "superseded by our own import of the official OFAC list",
    "Alt-Right.yaml": "political organisations and individuals; out of scope",
    "lockbit_tattoos.yaml": "web crawl of social media; low quality",
    "forsage.yaml": "web crawl; low quality",
    "coinjoin_bounty.yaml": "untrusted single forum post",
    "eosio-gambling_part*.yaml": "EOS accounts; chain not supported",
    "satoshidice_bch.yaml": "Bitcoin Cash; chain not supported",
    "bitzillions_ltc.yaml": "Litecoin; chain not supported",
    "etherhiding.yaml": "BNB Smart Chain; chain not supported",
    "demo.yaml": "demonstration pack",
    "protonmail.yaml": "single donation address; out of scope",
    "suidlanders.yaml": "organisation donation addresses; out of scope",
}

# ---- conversion -----------------------------------------------------------------------

SUPPORTED_CURRENCIES = {"BTC", "ETH", "TRX", "USDT", "USDC"}


def toml_str(s):
    return json.dumps(str(s), ensure_ascii=False)


def convert(gs_dir, spec):
    path = os.path.join(gs_dir, "packs", spec["file"])
    d = yaml.safe_load(open(path, encoding="utf-8"))
    tags = d.get("tags") or []
    pack_conf = CONFIDENCE.get(d.get("confidence"), "medium")
    groups = {}
    skipped = {"unsupported": 0, "invalid": 0, "skipped_labels": 0, "dropped": 0}
    drop = spec.get("drop", {})
    skip_re = re.compile(spec["skip_labels"][0]) if spec.get("skip_labels") else None
    for t in tags:
        cur = (t.get("currency") or d.get("currency") or "").upper()
        if cur not in SUPPORTED_CURRENCIES:
            skipped["unsupported"] += 1
            continue
        parsed = classify(str(t.get("address", "")))
        if parsed is None:
            skipped["invalid"] += 1
            continue
        chain, addr = parsed
        label = t.get("label") or d.get("label") or d.get("title")
        if skip_re and skip_re.search(str(label)):
            skipped["skipped_labels"] += 1
            continue
        if addr in drop:
            skipped["dropped"] += 1
            continue
        abuse = t.get("abuse") or d.get("abuse")
        cat = (
            spec.get("label_category", {}).get(label)
            or spec.get("category")
            or ABUSE.get(abuse)
            or CATEGORY.get(t.get("category") or d.get("category"))
            or "unknown_service"
        )
        tag_conf = t.get("confidence")
        conf = spec.get("confidence") or (
            CONFIDENCE.get(tag_conf, pack_conf) if tag_conf else pack_conf
        )
        entity = spec.get("entity") or label
        note = label if spec.get("entity") and label and label != entity else None
        source = t.get("source") or d.get("source")
        key = (entity, cat, conf, source, note)
        groups.setdefault(key, {"bitcoin": [], "ethereum": [], "tron": []})
        lst = groups[key][chain]
        if addr not in lst:
            lst.append(addr)
    # Pack-level defaults: the most common category/confidence.
    cats = {}
    confs = {}
    for (e, c, cf, s, n), addrs in groups.items():
        k = sum(len(v) for v in addrs.values())
        cats[c] = cats.get(c, 0) + k
        confs[cf] = confs.get(cf, 0) + k
    pack_cat = max(cats, key=cats.get) if cats else "unknown_service"
    pack_cf = max(confs, key=confs.get) if confs else pack_conf
    source = d.get("source") or (
        GRAPHSENSE_REPO + "/blob/master/packs/" + spec["file"].replace(os.sep, "/")
    )
    count = sum(len(v) for g in groups.values() for v in g.values())
    lines = [
        "# Generated by tools/import_graphsense.py from GraphSense TagPacks; do not edit.",
        "[pack]",
        f"id = {toml_str(spec['id'])}",
        f"title = {toml_str(spec.get('title') or d.get('title') or spec['id'])}",
        f"source = {toml_str(source)}",
        f"publisher = {toml_str(d.get('creator') or 'GraphSense')}",
        f"licence = {toml_str('MIT (GraphSense TagPacks); facts attributed to the original source')}",
    ]
    if d.get("lastmod"):
        lines.append(f"as_of = {toml_str(d['lastmod'])}")
    lines.append(f"via = {toml_str(VIA)}")
    description = " ".join(
        x for x in (" ".join(str(d.get("description") or "").split()), spec.get("description_note")) if x
    )
    if description:
        lines.append(f"description = {toml_str(description)}")
    lines += [f"category = {toml_str(pack_cat)}", f"confidence = {toml_str(pack_cf)}"]
    for (entity, cat, conf, src, note), addrs in sorted(
        groups.items(), key=lambda kv: (str(kv[0][0]).lower(), str(kv[0][3]))
    ):
        lines += ["", "[[group]]", f"entity = {toml_str(entity)}"]
        if cat != pack_cat:
            lines.append(f"category = {toml_str(cat)}")
        if conf != pack_cf:
            lines.append(f"confidence = {toml_str(conf)}")
        if src and src != source:
            lines.append(f"source = {toml_str(src)}")
        if note:
            lines.append(f"note = {toml_str(note)}")
        for chain in ("bitcoin", "ethereum", "tron"):
            if addrs[chain]:
                lines.append(f"{chain} = [")
                lines += [f"    {toml_str(a)}," for a in addrs[chain]]
                lines.append("]")
    return "\n".join(lines) + "\n", count, skipped, d


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    gs_dir, out_dir = sys.argv[1], sys.argv[2]
    try:
        commit = subprocess.run(
            ["git", "-C", gs_dir, "log", "-1", "--format=%h %cs"],
            capture_output=True, text=True, check=True,
        ).stdout.strip()
    except Exception:
        commit = "unknown"
    rows = []
    for spec in PACKS:
        text, count, skipped, d = convert(gs_dir, spec)
        if count == 0:
            print(f"skip {spec['file']}: no supported addresses")
            continue
        with open(os.path.join(out_dir, spec["id"] + ".toml"), "w", encoding="utf-8") as f:
            f.write(text)
        rows.append((spec, count, skipped, d))
        print(f"{spec['id']:<32} {count:>6}  (skipped {skipped})")
        if skipped["dropped"] < len(spec.get("drop", {})) or (spec.get("skip_labels") and not skipped["skipped_labels"]):
            sys.exit(f"{spec['id']}: a reviewed skip or drop no longer matches anything; review it")

    listed = {s["file"] for s in PACKS}
    all_files = sorted(
        os.path.relpath(p, os.path.join(gs_dir, "packs"))
        for p in glob.glob(os.path.join(gs_dir, "packs", "**", "*.yaml"), recursive=True)
    )
    unreviewed = [
        f for f in all_files
        if f not in listed and not any(fnmatch.fnmatch(f, pat) for pat in EXCLUDED)
    ]
    md = [
        "## Imported from GraphSense TagPacks",
        "",
        f"Repository: {GRAPHSENSE_REPO} (MIT), commit {commit}.",
        "Each label keeps a link to its original source.",
        "",
        "| Pack | Labels | Original source | GraphSense confidence |",
        "|---|---:|---|---|",
    ]
    for spec, count, skipped, d in rows:
        md.append(
            f"| `{spec['id']}` | {count} | {d.get('source') or 'per label'} | {d.get('confidence') or 'per label'} |"
        )
    skips = [(spec, sk["skipped_labels"]) for spec, _, sk, _ in rows if sk["skipped_labels"]]
    dropped = [(spec, a, why) for spec, *_ in rows for a, why in spec.get("drop", {}).items()]
    if skips or dropped:
        md += ["", "### Corrections", "",
               "Found by checking the labelled addresses on Ethereum (2026-11-28).", ""]
        for spec, n in skips:
            md.append(f"- `{spec['id']}`: {n} tag(s) skipped: {spec['skip_labels'][1]}.")
        for spec, a, why in dropped:
            md.append(f"- `{spec['id']}`: `{a}` dropped: {why}.")
    md += ["", "## Not imported from GraphSense, and why", "", "| Pack | Reason |", "|---|---|"]
    for pat, why in sorted(EXCLUDED.items()):
        md.append(f"| `{pat}` | {why} |")
    for f in unreviewed:
        md.append(f"| `{f}` | not yet reviewed |")
    replace_section(os.path.join(out_dir, "SOURCES.md"), "tools/import_graphsense.py", "\n".join(md))


def replace_section(path, tool, body):
    """Replace this tool's marked section of SOURCES.md; text outside the markers is
    hand-written and kept. The section is appended if the file has none yet."""
    begin = f"<!-- BEGIN generated by {tool}; edit the tool, not this section -->"
    end = f"<!-- END generated by {tool} -->"
    block = f"{begin}\n{body.rstrip()}\n{end}"
    try:
        text = open(path, encoding="utf-8").read()
    except FileNotFoundError:
        text = "# Label sources\n"
    if begin in text and end in text:
        head, rest = text.split(begin, 1)
        tail = rest.split(end, 1)[1]
        text = head + block + tail
    else:
        text = text.rstrip() + "\n\n" + block + "\n"
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


if __name__ == "__main__":
    main()
