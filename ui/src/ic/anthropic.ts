import Anthropic from "@anthropic-ai/sdk"
import type { ModelId, Reply, Transport } from "../logic/assistant.ts"

/**
 * The one module that talks to Anthropic (decision 0020). It sends the
 * conversation from this browser straight to `api.anthropic.com`, the one
 * host beyond the IC that the frontend's CSP lets a page reach, with the
 * key the person pasted.
 *
 * The key is given to this function and to nothing else: no canister call
 * carries it, nothing logs it, and the page keeps it in memory unless the
 * person asks this tab to remember it. Anthropic's SDK asks for
 * `dangerouslyAllowBrowser` because a key in a page is the page's to use;
 * here the person brings their own key to a page whose every byte the IC
 * certifies, and can take it back in Anthropic's console.
 */
export function anthropicTransport(key: string, model: ModelId): Transport {
  const client = new Anthropic({ apiKey: key.trim(), dangerouslyAllowBrowser: true, maxRetries: 2 })
  return async (request, onText, signal) => {
    const stream = client.beta.messages.stream(
      {
        model,
        max_tokens: 16_000,
        thinking: { type: "adaptive" },
        // The tools and the instructions are the same on every call of a
        // conversation, so they are read from the cache after the first.
        cache_control: { type: "ephemeral" },
        system: request.system,
        tools: request.tools,
        // The loop keeps each message as the API gave it, and gives it back so.
        messages: request.messages as Anthropic.Beta.Messages.BetaMessageParam[],
        // A model that declines for policy reasons hands over to the one
        // Anthropic names for it, where there is one.
        betas: ["server-side-fallback-2026-07-01"],
        fallbacks: "default",
      },
      { signal },
    )
    stream.on("text", onText)
    const message = await stream.finalMessage()
    return {
      content: message.content as unknown as Reply["content"],
      stop_reason: message.stop_reason,
    }
  }
}

/** Why a call of the API failed, in words for the person who pasted the key. */
export function anthropicFailure(error: unknown): string {
  if (error instanceof Anthropic.APIUserAbortError) return "Stopped."
  if (error instanceof Anthropic.AuthenticationError) {
    return "Anthropic did not accept the key. Check that it is whole and still active in the Anthropic console."
  }
  if (error instanceof Anthropic.PermissionDeniedError) {
    return "The key may not use this model. Pick another model, or check the key's workspace in the Anthropic console."
  }
  if (error instanceof Anthropic.NotFoundError) {
    return "Anthropic does not know this model for your key. Pick another model."
  }
  if (error instanceof Anthropic.RateLimitError) {
    return "Anthropic is limiting this key for now. Wait a minute and send it again."
  }
  if (error instanceof Anthropic.APIConnectionError) {
    return "This browser could not reach api.anthropic.com. Check the connection and send it again."
  }
  if (error instanceof Anthropic.APIError) {
    const status = typeof error.status === "number" ? error.status : undefined
    if (status !== undefined && status >= 500) {
      return "Anthropic had a problem answering. Send it again in a moment."
    }
    return `Anthropic refused the request: ${error.message.slice(0, 300)}`
  }
  return error instanceof Error ? error.message : String(error)
}
