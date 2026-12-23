<script lang="ts">
  import { tick, untrack } from "svelte";
  import AutoLock from "./AutoLock.svelte";
  import { versionLabel } from "./appVersion";
  import Modal from "./Modal.svelte";
  import { errorMessage } from "./errors";
  import { detectFonts, fontFamilyFor, setTermFont, setTermSize, setTermTheme, TERM_SIZE, termSettings } from "./termFont.svelte";
  import { TERM_THEMES, terminalPalette, type TermThemeId } from "./terminalThemes";
  import { MODES, THEMES, applyTheme, setMode, setScreenReaderMode, supportsMode, theme, token, type Mode, type ThemeId } from "./theme.svelte";
  import { updater } from "./updater.svelte";

  interface Props {
    vaultName: string;
    onRename: (name: string) => Promise<void>;
    onClose: () => void;
  }
  let { vaultName, onRename, onClose }: Props = $props();

  // The field's own value; the stored name only changes through `rename`.
  let name = $state(untrack(() => vaultName));
  let nameError = $state<string | null>(null);

  async function rename() {
    nameError = null;
    try {
      await onRename(name);
      name = name.trim();
    } catch (e) {
      nameError = errorMessage(e);
    }
  }

  const uid = $props.id();
  const CUSTOM = "\u0000custom";
  const ANSI = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightMagenta",
    "brightCyan",
    "brightWhite",
  ] as const;

  // Measured once, when the dialog opens.
  const installed = detectFonts();

  // Read once, when the dialog opens; stays empty if it cannot be read.
  let version = $state<string | null>(null);
  void versionLabel().then((v) => (version = v));

  let customOpen = $state(false);
  let customText = $state(installed.includes(termSettings.font) ? "" : termSettings.font);
  let customInput = $state<HTMLInputElement>();

  let fontChoice = $derived(
    customOpen ? CUSTOM : termSettings.font === "" ? "" : installed.includes(termSettings.font) ? termSettings.font : CUSTOM,
  );
  let modeless = $derived(!supportsMode(theme.id));

  let palette = $derived.by(() => {
    // The follow palette reads the tokens, which the Mica effect changes too.
    void theme.mica;
    return terminalPalette(termSettings.theme, theme.id, theme.effective);
  });
  let family = $derived.by(() => {
    // The theme default is the theme's --font-term token.
    void theme.id;
    return fontFamilyFor(termSettings.font) ?? token("--font-term");
  });

  /** xterm draws an opaque selection colour at 30% opacity; the preview does the same. */
  function selectionColor(c: string | undefined): string | undefined {
    return c?.startsWith("#") ? `color-mix(in srgb, ${c} 30%, transparent)` : c;
  }

  async function chooseFont(value: string) {
    if (value === CUSTOM) {
      customOpen = true;
      if (customText) setTermFont(customText);
      await tick();
      customInput?.focus();
      return;
    }
    customOpen = false;
    setTermFont(value);
  }

  function sizeChanged(input: HTMLInputElement) {
    // An emptied or invalid field is not a size: put the current one back.
    if (!Number.isFinite(input.valueAsNumber)) {
      input.value = String(termSettings.size);
      return;
    }
    setTermSize(input.valueAsNumber);
    // A clamped value (40 → 32) leaves the state unchanged, so put the field right by hand.
    input.value = String(termSettings.size);
  }

  function resetAppearance() {
    customOpen = false;
    customText = "";
    setTermTheme("follow");
    setTermFont("");
    setTermSize(TERM_SIZE.default);
    void setMode("dark");
    void applyTheme("mica-alt");
  }
</script>

<Modal labelledby="{uid}-title" initialFocus="[data-autofocus]" onEscape={onClose}>
  <div class="backdrop">
    <div class="card">
      <h3 id="{uid}-title">Settings</h3>
      <div class="body">
        <section aria-labelledby="{uid}-appearance">
          <h4 id="{uid}-appearance">Appearance</h4>
          <div class="grid">
            <label for="{uid}-theme">Theme</label>
            <select
              id="{uid}-theme"
              data-autofocus
              value={theme.id}
              onchange={(e) => applyTheme(e.currentTarget.value as ThemeId)}
            >
              {#each THEMES as t (t.id)}
                <option value={t.id}>{t.label}</option>
              {/each}
            </select>

            <label for="{uid}-mode">Mode</label>
            <div class="control">
              <select
                id="{uid}-mode"
                value={modeless ? "dark" : theme.mode}
                disabled={modeless}
                aria-describedby={modeless ? `${uid}-mode-hint` : undefined}
                onchange={(e) => setMode(e.currentTarget.value as Mode)}
              >
                {#each MODES as m (m.id)}
                  <option value={m.id}>{m.label}</option>
                {/each}
              </select>
              {#if modeless}<span class="hint" id="{uid}-mode-hint">Dark only</span>{/if}
            </div>

            <label for="{uid}-term-theme">Terminal theme</label>
            <select id="{uid}-term-theme" value={termSettings.theme} onchange={(e) => setTermTheme(e.currentTarget.value as TermThemeId)}>
              {#each TERM_THEMES as t (t.id)}
                <option value={t.id}>{t.label}</option>
              {/each}
            </select>

            <label for="{uid}-font">Terminal font</label>
            <div class="control">
              <select id="{uid}-font" value={fontChoice} onchange={(e) => chooseFont(e.currentTarget.value)}>
                <option value="">Theme default</option>
                {#each installed as name (name)}
                  <option value={name}>{name}</option>
                {/each}
                <option value={CUSTOM}>Custom…</option>
              </select>
              {#if fontChoice === CUSTOM}
                <input
                  bind:this={customInput}
                  aria-label="Custom font name"
                  placeholder="Font name, e.g. Iosevka"
                  maxlength="100"
                  autocomplete="off"
                  spellcheck="false"
                  bind:value={customText}
                  onchange={() => setTermFont(customText)}
                />
              {/if}
            </div>

            <label for="{uid}-size">Font size</label>
            <div class="size">
              <button
                type="button"
                aria-label="Smaller font"
                disabled={termSettings.size <= TERM_SIZE.min}
                onclick={() => setTermSize(termSettings.size - 1)}>−</button
              >
              <input
                id="{uid}-size"
                type="number"
                min={TERM_SIZE.min}
                max={TERM_SIZE.max}
                step="1"
                value={termSettings.size}
                onchange={(e) => sizeChanged(e.currentTarget)}
              />
              <button
                type="button"
                aria-label="Larger font"
                disabled={termSettings.size >= TERM_SIZE.max}
                onclick={() => setTermSize(termSettings.size + 1)}>+</button
              >
              <span class="hint">px, {TERM_SIZE.min}–{TERM_SIZE.max}</span>
            </div>
          </div>

          <div
            class="preview"
            role="img"
            aria-label="Terminal preview"
            style:background={palette.background}
            style:color={palette.foreground}
            style:font-family={family}
            style:font-size="{termSettings.size}px"
          >
            <!-- One line each: the preview keeps white space, as a terminal does. -->
            <div><span style:color={palette.green}>user@helix</span>:<span style:color={palette.blue}>~/projects</span>$ ls --color<span class="cursor" style:background={palette.cursor}> </span></div>
            <div><span style:background={selectionColor(palette.selectionBackground)}>selected text</span> and plain text</div>
            {#each [ANSI.slice(0, 8), ANSI.slice(8)] as row, r (r)}
              <div class="swatches">{#each row as name (name)}<span style:color={palette[name]}>■■</span>{/each}</div>
            {/each}
          </div>
        </section>

        <section aria-labelledby="{uid}-general">
          <h4 id="{uid}-general">General</h4>
          <div class="grid">
            <label for="{uid}-vault">Vault name</label>
            <div class="control">
              <input id="{uid}-vault" maxlength="64" autocomplete="off" bind:value={name} onchange={rename} />
              {#if nameError}<span class="error" role="alert">{nameError}</span>{/if}
            </div>

            <span class="label">Auto-lock</span>
            <div class="control"><AutoLock /></div>

            <span class="label">Screen reader</span>
            <label class="check" title="Makes the terminal readable by screen readers (slower)">
              <input type="checkbox" checked={theme.screenReader} onchange={(e) => setScreenReaderMode(e.currentTarget.checked)} />
              <span>Screen reader mode</span>
            </label>

            <span class="label">Updates</span>
            <div class="updates">
              <label class="check">
                <input type="checkbox" checked={updater.autoCheck} onchange={(e) => updater.setAutoCheck(e.currentTarget.checked)} />
                <span>Check on startup</span>
              </label>
              <div class="control">
                <button type="button" disabled={updater.checking || updater.installing} onclick={() => void updater.check()}>
                  {updater.checking ? "Checking…" : "Check for updates"}
                </button>
                {#if updater.available}
                  <button type="button" class="primary" onclick={() => updater.openDialog()}>
                    v{updater.available.version} available
                  </button>
                {:else if updater.upToDate}
                  <span class="hint" role="status">Up to date</span>
                {:else if updater.error}
                  <span class="error" role="alert">{updater.error}</span>
                {/if}
              </div>
            </div>
          </div>
        </section>
        {#if version}<p class="version">{version}</p>{/if}
      </div>
      <div class="buttons">
        <button type="button" onclick={resetAppearance}>Reset appearance</button>
        <span class="grow"></span>
        <button type="button" class="primary" onclick={onClose}>Close</button>
      </div>
    </div>
  </div>
</Modal>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
  }
  .card {
    width: 600px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 48px);
    display: grid;
    grid-template-rows: auto 1fr auto;
    gap: 12px;
    padding: 24px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  h3,
  h4 {
    margin: 0;
  }
  h4 {
    margin-bottom: 10px;
    font-size: 13px;
    font-weight: 600;
  }
  .body {
    min-height: 0;
    overflow-y: auto;
    display: grid;
    gap: 20px;
    /* Room for focus rings at the edge of the scroll area. */
    padding: 2px 4px;
  }
  /* Labels left on one line (Phosphor's monospace labels are wide), controls right; the
     controls are wide enough for the longest option. */
  .grid {
    display: grid;
    grid-template-columns: max-content minmax(15em, 1fr);
    align-items: center;
    gap: 10px 12px;
  }
  .grid > label,
  .label {
    display: block;
    white-space: nowrap;
    color: var(--text-dim);
    font-size: 13px;
  }
  .control {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .control select {
    flex: none;
    width: 15em;
  }
  .grid > select {
    width: 15em;
  }
  .control input {
    flex: 1;
    min-width: 0;
  }
  .hint {
    color: var(--text-dim);
    font-size: 12px;
  }
  .size {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .size button {
    width: 32px;
    padding: 6px 0;
  }
  .size input {
    width: 4.5em;
    text-align: center;
  }
  .check {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 8px;
    color: var(--text);
    font-size: 13px;
    cursor: pointer;
  }
  .check input {
    width: auto;
    margin: 0;
  }
  .updates {
    display: grid;
    gap: 8px;
  }
  .error {
    color: var(--danger);
    font-size: 12px;
  }
  .preview {
    margin-top: 14px;
    padding: 10px 12px;
    display: grid;
    gap: 2px;
    line-height: 1.35;
    white-space: pre;
    overflow-x: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }
  .cursor {
    display: inline-block;
    width: 0.6em;
  }
  .swatches {
    display: flex;
    gap: 0.4em;
  }
  .version {
    margin: 0;
    color: var(--text-dim);
    font-size: 12px;
    user-select: text;
  }
  .buttons {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
</style>
