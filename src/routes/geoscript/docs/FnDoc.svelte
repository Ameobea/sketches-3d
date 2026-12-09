<script lang="ts">
  import Example from './Example.svelte';
  import { richText } from 'src/geoscript/builtinDocs';
  import type { BuiltinFnDef } from './types';

  export let name: string;
  export let def: BuiltinFnDef;
</script>

<div class="root">
  <h3 class="fn-name" id={name}>
    <a href={`#${name}`} class="anchor-link" aria-label="Link to this function">{name}</a>
  </h3>
  {#if def.aliases.length > 0}
    <div class="fn-aliases">
      {def.aliases.length === 1 ? 'alias' : 'aliases'}:
      <span class="fn-alias">{def.aliases.join(', ')}</span>
    </div>
  {/if}
  {#each def.examples as example}
    <Example {example} />
  {/each}
  {#each def.signatures as sig}
    <div class="fn-signature">
      <div class="signature-line">
        <span class="sig-name">{name}</span>
        <span>(</span>
        {#each sig.arg_defs as arg, j}
          <span class="arg">
            <span class="arg-name">{arg.name || '...'}</span>
            {#if arg.name}<span>{': '}</span>{/if}
            <span class="arg-types">{arg.ty}</span>
            {#if arg.default_value !== 'Required'}
              <span class="arg-default">{arg.default_value.Optional[0]}</span>
            {/if}
          </span>
          {#if j < sig.arg_defs.length - 1}{', '}
          {/if}
        {/each}
        <span>)</span>
        <span>{': '}</span>
        <span class="return-type">{sig.return_ty}</span>
      </div>
      {#if sig.description}
        <div class="sig-description" use:richText={sig.description}></div>
      {/if}
      {#if sig.arg_defs.length > 0}
        <div class="args-list">
          <div class="args-title">Arguments:</div>
          <ul>
            {#each sig.arg_defs as arg}
              <li>
                <div class="arg-def">
                  {#if arg.name}
                    <span class="arg-name">{arg.name}</span>
                    <span class="arg-types" style="margin-left: -9px">: {arg.ty}</span>
                    {#if arg.default_value !== 'Required'}
                      <span class="arg-default" style="margin-left: -8px">
                        {arg.default_value.Optional[0]}
                      </span>
                    {/if}
                    {#if arg.description}<div class="arg-desc" use:richText={arg.description}></div>{/if}
                    {#if arg.callback.length}
                      <ul class="callback-params">
                        {#each arg.callback as [name, ty, doc]}
                          <li>
                            <span class="arg-name">{name}</span>
                            <span class="arg-types" style="margin-left: -9px">: {ty}</span>
                            {#if doc}<span class="arg-desc" use:richText={doc}></span>{/if}
                          </li>
                        {/each}
                      </ul>
                    {/if}
                  {:else}
                    <span class="arg-name">...</span>
                  {/if}
                </div>
              </li>
            {/each}
          </ul>
        </div>
      {/if}
    </div>
  {/each}
</div>

<style lang="css">
  .root {
    font-family: 'IBM Plex Mono', 'Hack', 'Roboto Mono', 'Courier New', Courier, monospace;
    display: block;
    color: #e0e0e0;
    padding: 4px 24px 16px 24px;
  }

  .fn-name {
    font-family: 'IBM Plex Mono', 'Hack', 'Roboto Mono', 'Courier New', Courier, monospace;
    font-size: 28px;
    font-weight: 600;
    margin-bottom: 18px;
    margin-top: 0;
    position: relative;
    scroll-margin-top: 70px;
  }

  .anchor-link {
    margin-right: 8px;
    color: #e0e0e0;
  }

  .fn-name:hover .anchor-link {
    opacity: 1;
    color: #cfcfcf;
  }

  .fn-aliases {
    font-size: 15.4px;
    color: #b8b8d0;
    margin-bottom: 16px;
    font-style: italic;
    margin-top: -15px;

    .fn-alias {
      font-style: normal;
      font-weight: 600;
    }
  }

  .fn-signature {
    margin-bottom: 15px;
    margin-left: 20px;
    padding: 12px 16px;
    background: #232323;
    border: 1px solid #32302f;
  }

  .signature-line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0;
    font-size: 16.8px;
    margin-bottom: 9px;
    color: #e0e0e0;
    white-space: pre-wrap;
    word-break: break-all;
  }

  .sig-name {
    font-weight: 600;
    color: #b8bb26;
    margin-right: 2px;
  }

  .arg {
    display: flex;
    align-items: center;
  }

  .arg-name {
    color: #83a598;
  }

  .arg-types {
    color: #fabd2f;
  }

  .arg-default {
    color: #d3869b;
  }

  .return-type {
    color: #fabd2f;
  }

  .arg-types,
  .return-type {
    font-variant-ligatures: none;
  }

  .arg-name,
  .arg-types,
  .return-type {
    overflow-wrap: break-word;
    white-space: nowrap;
  }

  .sig-description {
    margin-bottom: 8px;
    color: #b8b8d0;
    font-size: 15.4px;
    word-break: break-word;
  }

  .sig-description :global(.md-p),
  .arg-desc :global(.md-p) {
    margin: 0 0 8px;
  }

  .sig-description :global(.md-list),
  .arg-desc :global(.md-list) {
    margin: 4px 0 8px;
    padding-left: 22px;
  }

  .sig-description :global(.md-list li),
  .arg-desc :global(.md-list li) {
    margin-top: 3px;
  }

  .sig-description :global(.md-pre),
  .arg-desc :global(.md-pre) {
    margin: 4px 0 8px;
    padding: 8px 10px;
    background: rgba(255, 255, 255, 0.06);
    border-radius: 3px;
    white-space: pre-wrap;
    font-size: 14px;
  }

  .sig-description :global(code),
  .arg-desc :global(code) {
    color: #e8d5a3;
  }

  .args-list {
    padding-top: 8px;
    padding-bottom: 2px;

    ul {
      margin-top: 8px;
      margin-bottom: 2px;
    }
  }

  .args-title {
    font-weight: 600;
    margin-bottom: 0;
    color: #e0e0e0;
  }

  .arg-desc {
    color: #bbbbbb;
    font-size: 15.4px;
    margin: 2px 0 6px 12px;
  }

  .arg-default::before {
    content: '=';
    color: #fe8019;
    margin: 0 4px 4px;
    font-style: normal;
  }

  @media (max-width: 600px) {
    .root {
      padding: 4px 12px 8px 12px;
    }

    .fn-aliases {
      font-size: 14px;
      margin-bottom: 8px;
    }

    .fn-signature {
      margin-left: 8px;
      margin-bottom: 8px;
      padding: 6px 8px;
    }

    .fn-name {
      font-size: 24px;
      scroll-margin-top: 110px;
    }

    .signature-line {
      font-size: 14px;
    }

    .arg-desc {
      font-size: 14px;
    }

    .sig-description {
      font-size: 14px;
    }
  }
</style>
