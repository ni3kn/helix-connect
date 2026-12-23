import { mount } from "svelte";
import App from "./App.svelte";
import "@fontsource/ibm-plex-sans/400.css";
import "@fontsource/ibm-plex-sans/500.css";
import "@fontsource/ibm-plex-sans/600.css";
import "@fontsource/ibm-plex-mono/400.css";
import "@fontsource/ibm-plex-mono/500.css";
import "@fontsource/ibm-plex-mono/600.css";
import "@fontsource/martian-mono/400.css";
import "@fontsource/martian-mono/600.css";
import "./app.css";
import { applyTheme, theme } from "./lib/theme.svelte";

// Set the theme and its mode before the first render so the window never flashes another palette.
applyTheme(theme.id);

// xterm measures its cell size once at open, so the bundled terminal fonts must be loaded first.
const TERMINAL_FONTS = ['13px "IBM Plex Mono"', '13px "Martian Mono"'];
Promise.allSettled(TERMINAL_FONTS.map((f) => document.fonts.load(f))).finally(() => {
  mount(App, { target: document.getElementById("app")! });
});
