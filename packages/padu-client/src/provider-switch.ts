import type { AgentSession, ProviderKind } from "./generated";

/** Longest transcript tail handed to a newly selected agent. Mirrors padu-protocol. */
const HANDOFF_MAX_CHARS = 60_000;
const HANDOFF_PREAMBLE =
  "Earlier conversation from this task, handled by another coding agent. Use it as context only; do not redo completed work.";

/**
 * Hand the conversation to another agent. Everything owned by the old agent's
 * native session is dropped. Mirrors `AgentSession::switch_provider`.
 */
export function switchProvider(session: AgentSession, provider: ProviderKind): AgentSession {
  if (session.provider === provider) return session;
  return {
    ...session,
    provider,
    provider_cursor: null,
    agent_preset: null,
    available_commands: [],
    thread_goal: null,
    context_usage: null,
    runtime_event_cursor: null,
    turns: session.turns.map((turn) => ({
      ...turn,
      provider_turn_started: false,
      provider_resume_at: null,
    })),
    handoff_pending: session.messages.length > 0,
  };
}

/** The prompt to send to the agent. Mirrors `AgentSession::handoff_prompt`. */
export function handoffPrompt(session: AgentSession, prompt: string): string {
  if (!session.handoff_pending || prompt.trimStart().startsWith("/")) return prompt;
  const last = session.turns.at(-1);
  const activeTurn = last?.status === "running" ? last.id : null;
  const history = session.messages
    .filter((message) => activeTurn === null || message.turn_id !== activeTurn)
    .filter((message) => message.role !== "system" && message.content.trim())
    .map((message) => `${message.role === "user" ? "User" : "Assistant"}: ${message.content.trim()}`)
    .join("\n\n");
  if (!history) return prompt;
  // Keep the newest part: it matters most and bounds the token cost.
  const tail = Array.from(history).slice(-HANDOFF_MAX_CHARS).join("");
  return `${prompt}\n\n---\n${HANDOFF_PREAMBLE}\n\n${tail}`;
}
