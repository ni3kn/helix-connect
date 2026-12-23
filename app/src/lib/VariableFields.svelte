<script lang="ts">
  import type { Variable } from "./snippets";

  interface Props {
    vars: Variable[];
    values: Record<string, string>;
    /** The variable whose field shows "Enter a value for …". */
    missing: string | null;
    /** Unique per dialog, for the field ids. */
    idPrefix: string;
  }
  let { vars, values = $bindable(), missing, idPrefix }: Props = $props();
</script>

<!-- One field per variable, in the order of the body. Values are not logged or saved. -->
{#each vars as v, i (v.name)}
  {@const id = `${idPrefix}-var-${i}`}
  <label>
    {v.name}
    <input
      {id}
      data-var={v.name}
      bind:value={values[v.name]}
      autocomplete="off"
      spellcheck="false"
      placeholder={v.default === null ? "Required" : v.default === "" ? "(empty)" : v.default}
      aria-invalid={missing === v.name ? "true" : undefined}
      aria-describedby={missing === v.name ? `${id}-error` : v.default !== null ? `${id}-default` : undefined}
    />
    {#if missing === v.name}
      <small id="{id}-error" class="field-error">Enter a value for {v.name}</small>
    {:else if v.default !== null}
      <small id="{id}-default">{v.default === "" ? "Default: empty" : `Default: ${v.default}`}</small>
    {/if}
  </label>
{/each}

<style>
  small {
    color: var(--text-dim);
  }
  .field-error {
    color: var(--danger);
  }
</style>
