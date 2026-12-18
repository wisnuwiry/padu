import { describe, expect, test } from "bun:test";
import type { AgentSession } from "./generated";
import {
  sessionNeedsReview,
  sidebarLiveThinkingPreview,
  sidebarPreviewText,
  sidebarSessionBranch,
} from "./sidebar-preview";

describe("sidebar previews", () => {
  test("collapses whitespace and caps the excerpt", () => {
    expect(sidebarPreviewText("  hello\n\nworld  ")).toBe("hello world");
    expect(sidebarPreviewText("a".repeat(300)).length).toBe(240);
  });

  test("treats an unseen idle or failed reply as needing review", () => {
    expect(sessionNeedsReview({ status: "idle", last_reply_at: 10, last_seen_reply_at: 9 })).toBe(true);
    expect(sessionNeedsReview({ status: "failed", last_reply_at: 10, last_seen_reply_at: null })).toBe(true);
    expect(sessionNeedsReview({ status: "idle", last_reply_at: 10, last_seen_reply_at: 10 })).toBe(false);
    expect(sessionNeedsReview({ status: "working", last_reply_at: 10, last_seen_reply_at: null })).toBe(false);
  });

  test("prefers a worktree branch over the project's checkout", () => {
    const branches = new Map([["/repo/padu", "release/local"]]);
    expect(sidebarSessionBranch({ kind: "local" }, "/repo/padu", branches)).toBe("release/local");
    expect(sidebarSessionBranch(
      { kind: "worktree", path: "/repo/padu-wt", branch: "feature/sidebar" },
      "/repo/padu",
      branches,
    )).toBe("feature/sidebar");
    expect(sidebarSessionBranch(
      { kind: "newWorktree", baseBranch: "develop" },
      "/repo/padu",
      branches,
    )).toBe("develop");
    expect(sidebarSessionBranch({ kind: "local" }, null, branches)).toBe(null);
  });

  test("reads only the streaming session's thinking tail", () => {
    const session = {
      status: "working",
      transcript_blocks: [
        {
          after_message: 1,
          turn_id: null,
          content: {
            kind: "activities",
            data: [{ reasoning: { content: "deciding the layout" } }],
          },
        },
      ],
    } as unknown as AgentSession;
    expect(sidebarLiveThinkingPreview(session)).toBe("deciding the layout");
    expect(sidebarLiveThinkingPreview({ ...session, status: "idle" })).toBe(null);
  });
});
