/**
 * Fixed chart identity per provider. Color follows the entity, never its rank,
 * so a provider keeps its hue whatever else is on screen. Only tools with local
 * logs appear in usage charts; the first three slots are validated as a set in
 * both themes, later ones rely on the legend and tooltip as well as hue.
 */
const META: Record<string, { short: string; slot: number }> = {
  openai: { short: "Codex", slot: 1 },
  claude: { short: "Claude Code", slot: 2 },
  gemini: { short: "Gemini CLI", slot: 3 },
  opencode: { short: "OpenCode", slot: 4 },
  amp: { short: "Amp", slot: 5 },
  factory: { short: "Droid", slot: 6 },
  goose: { short: "Goose", slot: 7 },
  antigravity: { short: "Antigravity", slot: 8 },
};

export const providerOrder = (id: string) => META[id]?.slot ?? 99;

export const providerShortName = (id: string) => META[id]?.short ?? id;

export const providerColor = (id: string) => `var(--series-${META[id]?.slot ?? 7})`;
