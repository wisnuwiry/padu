import type { IncludedQuota, OnDemandQuota } from "./generated";

/** Providers whose tasks show the sidebar quota card. Cursor CLI and Grok Build bill one account. */
export const ACCOUNT_QUOTA_PROVIDERS = ["cursor", "grok"] as const;

export type AccountQuotaProvider = (typeof ACCOUNT_QUOTA_PROVIDERS)[number];

export function supportsAccountQuota(provider: string): provider is AccountQuotaProvider {
  return (ACCOUNT_QUOTA_PROVIDERS as readonly string[]).includes(provider);
}

export function quotaRemaining(usedPercent: number): number {
  return Math.max(0, Math.min(100, 100 - usedPercent));
}

/** `54%`, or `<1%` when a sliver of the allowance is left. */
export function formatRemainingPercent(usedPercent: number): string {
  const remaining = quotaRemaining(usedPercent);
  if (remaining > 0 && remaining < 1) return "<1%";
  return `${Math.round(remaining)}%`;
}

export function formatQuotaDollars(dollars: number): string {
  const rounded = Math.round(dollars * 100) / 100;
  return Number.isInteger(rounded) ? `$${rounded}` : `$${rounded.toFixed(2)}`;
}

export function quotaTone(remaining: number): "ok" | "warn" | "danger" {
  if (remaining <= 10) return "danger";
  if (remaining <= 25) return "warn";
  return "ok";
}

/** Local `M/D HH:MM`. `null` once the reset instant has passed. */
export function quotaResetStamp(resetsAtSec: number, nowMs = Date.now()): string | null {
  if (!Number.isFinite(resetsAtSec) || resetsAtSec * 1000 <= nowMs) return null;
  const date = new Date(resetsAtSec * 1000);
  const hours = String(date.getHours()).padStart(2, "0");
  const minutes = String(date.getMinutes()).padStart(2, "0");
  return `${date.getMonth() + 1}/${date.getDate()} ${hours}:${minutes}`;
}

export function worstQuotaRemaining(included: IncludedQuota): number {
  const total = quotaRemaining(included.usedPercent);
  const api = included.apiUsedPercent == null ? 100 : quotaRemaining(included.apiUsedPercent);
  return Math.min(total, api);
}

/** The card only mentions on-demand spend once the included remainder is nearly gone. */
export function showOnDemandHint(
  included: IncludedQuota,
  onDemand: OnDemandQuota | null | undefined,
): boolean {
  if (!onDemand || onDemand.kind !== "fixed") return false;
  const api = included.apiUsedPercent == null ? 100 : quotaRemaining(included.apiUsedPercent);
  return quotaRemaining(included.usedPercent) <= 15 || api <= 15;
}
