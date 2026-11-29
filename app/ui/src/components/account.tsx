// Building blocks for Ethereum and Tron pages: addresses with their labels, assets with what
// is known about their contract, transfer kinds.

import type { AccountChain, AssetView, Chain, LabelView, TransferKind } from "../api/types";
import { knownToken, NATIVE, tokenStatus } from "../lib/assets";
import { shortId } from "../lib/format";
import { href } from "../lib/route";
import { LabelInline } from "./bits";

/** An address on an account chain, linked to its page, with its label (marked as a label). */
export function AccountWho({
  chain,
  address,
  label,
  short = false,
}: {
  chain: AccountChain;
  address: string | null;
  label: LabelView | null;
  short?: boolean;
}) {
  return (
    <div style={{ display: "grid", gap: 3 }}>
      {address ? (
        <a className="mono small" href={href({ page: "aaddress", chain, address })} title={address}>
          {short ? shortId(address, 10, 8) : address}
        </a>
      ) : (
        <span className="muted small">No address (creates a contract)</span>
      )}
      {label && <LabelInline label={label} />}
    </div>
  );
}

/**
 * An asset: the native coin, or a token with its contract. A token's symbol is chosen by
 * whoever deployed it, so the official contracts are named and look-alikes are flagged.
 */
export function AssetTag({ chain, asset }: { chain: AccountChain; asset: AssetView }) {
  const status = tokenStatus(chain, asset);
  const known = knownToken(chain, asset.contract);
  return (
    <span className="asset-tag">
      <strong>{asset.symbol}</strong>
      {status === "native" && <span className="muted small"> native coin</span>}
      {asset.contract && (
        <>
          {" "}
          <a
            className="mono small"
            href={href({ page: "aaddress", chain, address: asset.contract })}
            title={`Token contract ${asset.contract}`}
          >
            {shortId(asset.contract, 8, 6)}
          </a>
        </>
      )}
      {status === "official" && known && (
        <span className="small muted" title="This is the issuer's official token contract">
          {" "}
          · {known.issuer}'s official contract
        </span>
      )}
      {status === "lookalike" && (
        <span
          className="tag-warning small"
          title={`Anyone can deploy a token called ${asset.symbol}. This contract is not the official one: the token may be worthless (look-alike tokens are used in address-poisoning scams).`}
        >
          {" "}
          not the official {asset.symbol}
        </span>
      )}
    </span>
  );
}

export function transferKindName(chain: AccountChain, kind: TransferKind): string {
  const coin = NATIVE[chain].symbol;
  switch (kind) {
    case "native":
      return `${coin} payment`;
    case "internal":
      return `Internal ${coin} transfer`;
    case "token":
      return "Token transfer";
  }
}

export function transferKindHelp(chain: AccountChain, kind: TransferKind): string {
  const coin = NATIVE[chain].symbol;
  switch (kind) {
    case "native":
      return `The transaction's own ${coin} value, sent by its sender.`;
    case "internal":
      return `${coin} moved by a contract while the transaction ran (an internal transaction).`;
    case "token":
      return `A token transfer recorded by the token contract (${chain === "tron" ? "TRC-20" : "ERC-20"} Transfer event).`;
  }
}

/** Which chain the trace form is for: links, so the choice is in the address. */
export function ChainSwitch({ chain }: { chain: Chain }) {
  const items: [Chain, string, string][] = [
    ["bitcoin", "Bitcoin", href({ page: "trace", params: null })],
    ["ethereum", "Ethereum", href({ page: "atrace", chain: "ethereum", params: null })],
    ["tron", "Tron", href({ page: "atrace", chain: "tron", params: null })],
  ];
  return (
    <div className="field">
      <span>Chain</span>
      <nav className="segmented" aria-label="Chain">
        {items.map(([c, name, link]) => (
          <a key={c} href={link} aria-current={c === chain ? "page" : undefined}>
            {name}
          </a>
        ))}
      </nav>
    </div>
  );
}
