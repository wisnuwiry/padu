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

describe("turn start after a switch", () => {
  const start = async (content: string | null) => {
    const { reduceRuntimeEvent } = await import("./event-reducer");
    const switched = switchProvider(session, "claude");
    const messages = content === null
      ? switched.messages
      : [...switched.messages, { id: "m3", role: "user", content, turn_id: "t2" }];
    const running = {
      ...switched,
      messages,
      turns: [...switched.turns, { id: "t2", status: "running", provider_turn_started: false }],
    } as unknown as AgentSession;
    const event = {
      sessionId: "s",
      runtimeId: "r",
      epoch: "e",
      sequence: 1,
      event: { kind: "turnStarted", payload: null },
    };
    return reduceRuntimeEvent(running, event as never).session.handoff_pending;
  };

  test("clears the debt only once a prompt could carry it", async () => {
    expect(await start("next")).toBe(false);
    expect(await start("/help")).toBe(true);
    expect(await start(null)).toBe(true);
  });
});
