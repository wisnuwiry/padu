import { describe, expect, test } from "bun:test";

import type { AgentSession } from "./generated";
import { handoffPrompt, switchProvider } from "./provider-switch";

const session = {
  provider: "codex",
  provider_cursor: { provider: "codex", threadId: "native" },
  turns: [{ id: "t1", status: "completed", provider_turn_started: true }],
  messages: [
    { role: "user", content: "first prompt", turn_id: "t1" },
    { role: "assistant", content: "first answer", turn_id: "t1" },
  ],
} as unknown as AgentSession;

describe("provider switch", () => {
  test("drops the native session and carries the transcript", () => {
    const switched = switchProvider(session, "claude");
    expect(switched.provider_cursor).toBeNull();
    expect(switched.turns[0]?.provider_turn_started).toBe(false);
    const prompt = handoffPrompt(switched, "next");
    expect(prompt.startsWith("next")).toBe(true);
    expect(prompt).toContain("User: first prompt");
    expect(prompt).toContain("Assistant: first answer");
    expect(handoffPrompt(switched, "/help")).toBe("/help");
  });

  test("leaves a session on the same provider alone", () => {
    expect(switchProvider(session, "codex")).toBe(session);
    expect(handoffPrompt(session, "next")).toBe("next");
  });
});
