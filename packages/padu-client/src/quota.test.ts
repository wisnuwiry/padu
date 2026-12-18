import { describe, expect, test } from "bun:test";
import {
  formatQuotaDollars,
  formatRemainingPercent,
  quotaRemaining,
  quotaTone,
  showOnDemandHint,
  supportsAccountQuota,
  worstQuotaRemaining,
} from "./quota";
import type { IncludedQuota, OnDemandQuota } from "./generated";

const included = (patch: Partial<IncludedQuota> = {}): IncludedQuota => ({
  usedPercent: 45.8,
  autoUsedPercent: 36.6,
  apiUsedPercent: 94.3,
  ...patch,
});

const onDemand = (patch: Partial<OnDemandQuota> = {}): OnDemandQuota => ({
  kind: "fixed",
  usedDollars: 0,
  limitDollars: 172,
  remainingDollars: 172,
  ...patch,
});

describe("account quota formatting", () => {
  test("only cursor and grok tasks show the card", () => {
    expect(supportsAccountQuota("cursor")).toBe(true);
    expect(supportsAccountQuota("grok")).toBe(true);
    expect(supportsAccountQuota("claude")).toBe(false);
  });

  test("formats a sliver as <1% and rounds the rest", () => {
    expect(formatRemainingPercent(0)).toBe("100%");
    expect(formatRemainingPercent(45.8)).toBe("54%");
    expect(formatRemainingPercent(99.4)).toBe("<1%");
    expect(formatRemainingPercent(100)).toBe("0%");
    expect(quotaRemaining(150)).toBe(0);
  });

  test("formats whole dollars without cents", () => {
    expect(formatQuotaDollars(172)).toBe("$172");
    expect(formatQuotaDollars(12.5)).toBe("$12.50");
  });

  test("tones follow the remaining allowance", () => {
    expect(quotaTone(54)).toBe("ok");
    expect(quotaTone(25)).toBe("warn");
    expect(quotaTone(10)).toBe("danger");
    expect(worstQuotaRemaining(included())).toBeCloseTo(5.7, 5);
  });

  test("mentions on-demand only for a fixed cap that is nearly exhausted", () => {
    expect(showOnDemandHint(included(), onDemand())).toBe(true);
    expect(showOnDemandHint(included({ apiUsedPercent: 10, usedPercent: 10 }), onDemand())).toBe(false);
    expect(showOnDemandHint(included(), onDemand({ kind: "unlimited" }))).toBe(false);
    expect(showOnDemandHint(included(), null)).toBe(false);
  });
});
