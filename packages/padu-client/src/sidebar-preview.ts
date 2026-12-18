import type { AgentSession, SessionWorkspace } from "./generated";

/** Characters kept for one sidebar preview excerpt. */
export const SIDEBAR_PREVIEW_CHARS = 240;

/** Collapse whitespace and keep the leading excerpt. */
export function sidebarPreviewText(text: string): string {
  let out = "";
  let pendingSpace = false;
  let scanned = 0;
  let kept = 0;
  for (const ch of text) {
    scanned += 1;
    if (scanned > 2_000) break;
    if (/\s/u.test(ch)) {
      pendingSpace = out.length > 0;
      continue;
    }
    if (pendingSpace) {
      out += " ";
      pendingSpace = false;
    }
    out += ch;
    kept += 1;
    if (kept >= SIDEBAR_PREVIEW_CHARS) break;
  }
  return out;
}

/** Excerpt from the end of a live thinking buffer, without scanning the whole string. */
export function sidebarPreviewTail(text: string): string {
  const start = Math.max(0, text.length - 1_600);
  return sidebarPreviewText(text.slice(start));
}

/** Idle or failed session whose latest reply has not been opened. */
export function sessionNeedsReview(session: {
  status: string;
  last_reply_at?: number | null;
  last_seen_reply_at?: number | null;
}): boolean {
  if (session.status !== "idle" && session.status !== "failed") return false;
  const reply = session.last_reply_at;
  if (reply == null) return false;
  const seen = session.last_seen_reply_at;
  return seen == null || reply > seen;
}

/** In-memory thinking tail for the session that is streaming. */
export function sidebarLiveThinkingPreview(session: AgentSession): string | null {
  if (session.status !== "working" && session.status !== "connecting") return null;
  const blocks = session.transcript_blocks ?? [];
  for (let index = blocks.length - 1; index >= 0; index -= 1) {
    const block = blocks[index];
    if (!block) continue;
    const activities =
      block.content.kind === "activities"
        ? block.content.data
        : [{ reasoning: block.content.data }];
    for (let activityIndex = activities.length - 1; activityIndex >= 0; activityIndex -= 1) {
      const content = activities[activityIndex]?.reasoning?.content;
      if (!content || !content.trim()) continue;
      const preview = sidebarPreviewTail(content);
      if (preview) return preview;
    }
  }
  return null;
}

/** Branch stored on the session. An ordinary checkout has none. */
export function persistedSessionBranch(
  workspace: SessionWorkspace | null | undefined,
): string | null {
  if (!workspace || workspace.kind === "local") return null;
  if (workspace.kind === "newWorktree") {
    const branch = workspace.baseBranch?.trim();
    return branch ? branch : null;
  }
  const branch = workspace.branch.trim();
  return branch ? branch : null;
}

/**
 * Branch drawn beside the project name. Worktrees use the stored branch; a
 * local checkout uses the cached HEAD for that project path.
 */
export function sidebarSessionBranch(
  workspace: SessionWorkspace | null | undefined,
  projectPath: string | null | undefined,
  branchesByPath: ReadonlyMap<string, string>,
): string | null {
  const persisted = persistedSessionBranch(workspace);
  if (persisted) return persisted;
  if (!projectPath) return null;
  return branchesByPath.get(projectPath) ?? null;
}

/** Assistant excerpt for a sidebar row. Live thinking wins for the streaming copy. */
export function sidebarAssistantExcerpt(
  session: AgentSession,
  hydrated?: AgentSession | null,
): string | null {
  if (
    hydrated &&
    (session.status === "working" || session.status === "connecting")
  ) {
    const live = sidebarLiveThinkingPreview(hydrated);
    if (live) return live;
  }
  return session.last_assistant_preview ?? null;
}
