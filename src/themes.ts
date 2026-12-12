import type { ITheme } from "@xterm/xterm";
import { tr } from "./i18n";

export interface Theme {
  id: string;
  name: string;
  light?: boolean;
  /** UI surface colors (hex, opacity is applied on top) */
  bg: string;
  sidebar: string;
  card: string;
  hover: string;
  active: string;
  text: string;
  textDim: string;
  textFaint: string;
  accent: string;
  green: string;
  term: ITheme;
}

const ansiDark = {
  black: "#2a2838", red: "#ff6b8b", green: "#5ee38a", yellow: "#f5d76e", blue: "#6aa8ff", magenta: "#c08bff",
  cyan: "#5fd7f0", white: "#d9d6e8", brightBlack: "#5c5973", brightRed: "#ff8fa6", brightGreen: "#86f0a8",
  brightYellow: "#ffe59a", brightBlue: "#94c0ff", brightMagenta: "#d6b0ff", brightCyan: "#8be6f7", brightWhite: "#ffffff",
};

export const THEMES: Theme[] = [
  {
    id: "charcoal", get name() { return tr("themes.charcoal"); },
    bg: "#0a0a0a", sidebar: "#0f0f0f", card: "#141414", hover: "#1c1c1c", active: "#242424",
    text: "#ededed", textDim: "#8a8a8a", textFaint: "#565656", accent: "#d4d4d4", green: "#4ade80",
    term: {
      foreground: "#e5e5e5", cursor: "#f5f5f5", selectionBackground: "#ffffff30",
      black: "#262626", red: "#f87171", green: "#4ade80", yellow: "#facc15", blue: "#60a5fa", magenta: "#c084fc",
      cyan: "#22d3ee", white: "#d4d4d4", brightBlack: "#525252", brightRed: "#fca5a5", brightGreen: "#86efac",
      brightYellow: "#fde047", brightBlue: "#93c5fd", brightMagenta: "#d8b4fe", brightCyan: "#67e8f9", brightWhite: "#ffffff",
    },
  },
  {
    id: "aurora", get name() { return tr("themes.aurora"); },
    bg: "#0c0b14", sidebar: "#100e1a", card: "#15131f", hover: "#1d1a2b", active: "#241f3a",
    text: "#e9e7f3", textDim: "#8f8ba6", textFaint: "#5f5b76", accent: "#8b5cf6", green: "#4ade80",
    term: { foreground: "#e7e5f2", cursor: "#f2f0ff", selectionBackground: "#7c5cff55", ...ansiDark },
  },
  {
    id: "ocean", get name() { return tr("themes.ocean"); },
    bg: "#0a1018", sidebar: "#0d1520", card: "#111b28", hover: "#172435", active: "#1b2d45",
    text: "#e4ecf5", textDim: "#8095ad", textFaint: "#506378", accent: "#38bdf8", green: "#34d399",
    term: { foreground: "#dbe7f3", cursor: "#7dd3fc", selectionBackground: "#38bdf855", ...ansiDark, blue: "#60a5fa", cyan: "#22d3ee" },
  },
  {
    id: "graphite", get name() { return tr("themes.graphite"); },
    bg: "#111113", sidebar: "#151518", card: "#1a1a1e", hover: "#232328", active: "#2b2b31",
    text: "#ececef", textDim: "#9a9aa3", textFaint: "#62626b", accent: "#f97316", green: "#4ade80",
    term: { foreground: "#e6e6e9", cursor: "#fb923c", selectionBackground: "#f9731655", ...ansiDark, magenta: "#e879f9", yellow: "#fbbf24" },
  },
  {
    id: "forest", get name() { return tr("themes.forest"); },
    bg: "#0a120e", sidebar: "#0d1712", card: "#111d17", hover: "#17271f", active: "#1c3127",
    text: "#e3efe8", textDim: "#86a394", textFaint: "#566b60", accent: "#10b981", green: "#4ade80",
    term: { foreground: "#dcebe2", cursor: "#6ee7b7", selectionBackground: "#10b98155", ...ansiDark },
  },
  {
    id: "rose", get name() { return tr("themes.rose"); },
    bg: "#140b12", sidebar: "#190e17", card: "#1f121c", hover: "#2a1826", active: "#361d30",
    text: "#f5e6ef", textDim: "#ad8aa0", textFaint: "#735a69", accent: "#ec4899", green: "#4ade80",
    term: { foreground: "#f3e4ed", cursor: "#f9a8d4", selectionBackground: "#ec489955", ...ansiDark, magenta: "#f472b6" },
  },
  {
    id: "daylight", get name() { return tr("themes.daylight"); }, light: true,
    bg: "#f6f5fa", sidebar: "#efedf5", card: "#ffffff", hover: "#e7e4f0", active: "#ded8f5",
    text: "#1d1b26", textDim: "#6a6680", textFaint: "#9d99b0", accent: "#7c3aed", green: "#16a34a",
    term: {
      foreground: "#24212f", cursor: "#7c3aed", selectionBackground: "#7c3aed33",
      black: "#24212f", red: "#d42a4c", green: "#1f9d55", yellow: "#a16207", blue: "#2563eb", magenta: "#9333ea",
      cyan: "#0e7490", white: "#9d99b0", brightBlack: "#6a6680", brightRed: "#e11d48", brightGreen: "#16a34a",
      brightYellow: "#ca8a04", brightBlue: "#3b82f6", brightMagenta: "#a855f7", brightCyan: "#0891b2", brightWhite: "#1d1b26",
    },
  },
];

export const getTheme = (id: string) => THEMES.find((t) => t.id === id) ?? THEMES[0];

const rgba = (hex: string, a: number) => {
  const n = parseInt(hex.slice(1), 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
};

/** Writes the theme into CSS variables; `opacity` (0.3–1) makes surfaces see-through. */
export function applyTheme(t: Theme, opacity: number) {
  const s = document.documentElement.style;
  const solid = (a: number) => Math.min(1, a);
  s.setProperty("--bg", rgba(t.bg, opacity));
  s.setProperty("--bg-sidebar", rgba(t.sidebar, opacity));
  s.setProperty("--bg-term", rgba(t.bg, opacity));
  s.setProperty("--bg-elev", rgba(t.card, solid(opacity + 0.1)));
  s.setProperty("--bg-card", rgba(t.card, solid(opacity + 0.15)));
  s.setProperty("--bg-hover", rgba(t.hover, solid(opacity + 0.2)));
  s.setProperty("--bg-active", rgba(t.active, solid(opacity + 0.25)));
  s.setProperty("--bg-popup", t.card);
  s.setProperty("--text", t.text);
  s.setProperty("--text-soft", rgba(t.text, 0.82));
  s.setProperty("--text-dim", t.textDim);
  s.setProperty("--text-faint", t.textFaint);
  s.setProperty("--accent", t.accent);
  const n = parseInt(t.accent.slice(1), 16);
  const lum = (0.299 * ((n >> 16) & 255) + 0.587 * ((n >> 8) & 255) + 0.114 * (n & 255)) / 255;
  s.setProperty("--on-accent", lum > 0.6 ? "#0a0a0a" : "#ffffff");
  s.setProperty("--accent-soft", rgba(t.accent, 0.16));
  s.setProperty("--accent-ring", rgba(t.accent, 0.6));
  s.setProperty("--accent-glow", rgba(t.accent, 0.25));
  s.setProperty("--green", t.green);
  // Borderless design: surfaces separate by tone and shadow, not outlines.
  s.setProperty("--border", "transparent");
  s.setProperty("--border-strong", "transparent");
  // text on a tinted badge: 4.5:1 or better on the tint over the surface, light and dark
  s.setProperty("--warn-text", t.light ? "#7a4a00" : "#e0b357");
  s.setProperty("--danger-text", t.light ? "#a61b1b" : "#f87171");
  s.setProperty("--track", t.light ? "rgba(0,0,0,0.08)" : "rgba(255,255,255,0.08)");
  document.documentElement.style.colorScheme = t.light ? "light" : "dark";
}

/** xterm theme with a transparent background: the pane behind it carries the (translucent) color. */
export const xtermTheme = (t: Theme): ITheme => ({ ...t.term, background: "#00000000", cursorAccent: t.bg });
