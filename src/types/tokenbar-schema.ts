// tokenbar-schema/v1 — shared contract with the local HTTP bridge
// (`GET /v1/snapshot`), exported `tokenbar-snapshot.json` and the
// TokenCosts web dashboard. Must stay in sync with src-tauri/src/schema.rs.

export type ProviderId =
  | "claude" | "openai" | "grok" | "cursor" | "copilot" | "gemini"
  | "openrouter" | "anthropic-api" | "openai-api"
  | "windsurf" | "kiro" | "antigravity"
  | "deepseek" | "glm" | "kimi" | "minimax" | "custom";

export type WindowId = "session_5h" | "weekly" | "monthly" | "daily" | "credits";

export interface QuotaWindow {
  windowId: WindowId;
  label: string;
  durationSeconds: number | null; // 18000 for 5h, 604800 for 7d
  usedPercent: number; // 0..100
  remainingPercent: number; // 0..100 (= 100 - usedPercent)
  usedValue?: number | null;
  limitValue?: number | null;
  unit?: "percent" | "requests" | "usd" | "tokens" | "credits";
  resetsAt: string | null; // ISO-8601 UTC
  paceRatio?: number | null; // 1.0 = steady, >1.2 = burning fast
}

export interface ProviderSnapshot {
  providerId: ProviderId;
  displayName: string;
  planName: string;
  billingType: "subscription" | "api_prepaid" | "api_postpaid" | "free";
  monthlyPriceUsd: number | null;
  dataMode: "live_oauth" | "live_cli" | "live_cookie" | "live_api_key" | "local_logs_only" | "manual";
  status: "ok" | "stale" | "auth_required" | "rate_limited" | "error";
  serviceHealth?: "operational" | "degraded" | "outage" | "unknown";
  statusMessage?: string | null;
  updatedAt: string; // ISO-8601 UTC
  windows: QuotaWindow[];
  extraCreditsUsd?: {
    usedUsd: number;
    remainingUsd: number | null;
    limitUsd: number | null;
  } | null;
}

export interface UsageBucket {
  bucketStart: string; // ISO-8601 UTC aligned to hour (last 48h) or day (up to 30d)
  granularity: "hour" | "day";
  providerId: string;
  modelId: string; // aligned to https://tokencostsai.com/prices-current.json IDs when possible
  requests: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  reasoningTokens?: number;
  estimatedApiCostUsd?: number | null;
}

export interface TokenBarSnapshotV1 {
  schemaVersion: "tokenbar-schema/v1";
  generatedAt: string; // ISO-8601 UTC
  source: {
    app: "tokenbar-desktop";
    appVersion: string;
    platform: "macos" | "windows" | "linux";
    deviceId: string; // random local UUID, never OS username or hostname
  };
  providers: ProviderSnapshot[];
  usageBuckets: UsageBucket[];
}
