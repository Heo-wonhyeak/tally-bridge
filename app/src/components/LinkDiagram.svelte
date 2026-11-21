<!-- 두 대 연결 상태 그림: [ATEM] → [보내는 PC] → [받는 PC] → [탈리 n대]. 구간마다 색과 글자, 문제 구간은 문장으로. -->
<script lang="ts">
  import type { Diagram } from "../lib/link";

  let { diagram, compact = false }: { diagram: Diagram; compact?: boolean } = $props();
</script>

<div class="diagram" class:compact data-help="link-diagram" data-link-diagram>
  <div class="chain">
    {#each diagram.nodes as node, i (i)}
      <div class="node tone-{node.tone}">
        <div class="label">{node.label}</div>
        <div class="sub small">{node.sub}</div>
      </div>
      {#if i < diagram.edges.length}
        {@const edge = diagram.edges[i]!}
        <div class="edge tone-{edge.tone}">
          <div class="line" aria-hidden="true"></div>
          <div class="text"><span class="state {edge.tone}">{edge.text}</span></div>
        </div>
      {/if}
    {/each}
  </div>
  {#if diagram.state === "problem"}
    <div class="problem"><b>문제 구간</b> {diagram.problem}</div>
  {:else if diagram.state === "waiting"}
    <div class="waiting"><b>연결 대기</b> {diagram.problem}</div>
  {:else}
    <div class="fine">모든 구간 정상</div>
  {/if}
</div>

<style>
  .diagram {
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 16px 18px 14px;
    margin-bottom: 16px;
  }

  .chain {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 118px minmax(0, 1fr) 118px minmax(0, 1fr) 118px minmax(0, 1fr);
    align-items: center;
  }

  .node {
    border: 2px solid var(--line-strong);
    border-radius: 8px;
    padding: 10px 12px;
    min-width: 0;
    background: var(--field);
  }

  .node .label {
    font-weight: 700;
    font-size: 15px;
    line-height: 1.3;
    word-break: keep-all;
    overflow-wrap: anywhere;
  }

  .node .sub {
    color: var(--sub);
    line-height: 1.35;
    word-break: keep-all;
    overflow-wrap: anywhere;
  }

  .node.tone-ok {
    border-color: var(--green);
  }

  .node.tone-bad {
    border-color: var(--red);
    background: var(--red-bg);
  }

  .node.tone-warn {
    border-color: var(--yellow-line);
    background: var(--yellow-bg);
  }

  .edge {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding: 0 6px;
  }

  .edge .line {
    width: 100%;
    height: 4px;
    border-radius: 2px;
    background: var(--gray);
    position: relative;
  }

  .edge .line::after {
    content: "";
    position: absolute;
    right: -2px;
    top: -5px;
    border-left: 9px solid var(--gray);
    border-top: 7px solid transparent;
    border-bottom: 7px solid transparent;
  }

  .edge.tone-ok .line {
    background: var(--green);
  }

  .edge.tone-ok .line::after {
    border-left-color: var(--green);
  }

  .edge.tone-bad .line {
    background: var(--red);
  }

  .edge.tone-bad .line::after {
    border-left-color: var(--red);
  }

  .edge.tone-warn .line {
    background: var(--yellow-line);
  }

  .edge.tone-warn .line::after {
    border-left-color: var(--yellow-line);
  }

  .edge .text {
    font-size: 12px;
    text-align: center;
    line-height: 1.3;
  }

  .edge .text .state::before {
    width: 8px;
    height: 8px;
  }

  .problem {
    margin-top: 12px;
    color: var(--red-text);
    font-weight: 600;
  }

  .problem b {
    background: var(--red);
    color: #fff;
    border-radius: 3px;
    padding: 1px 7px;
    margin-right: 6px;
    font-size: 12px;
  }

  .waiting {
    margin-top: 12px;
    color: var(--yellow-text);
    font-weight: 600;
  }

  .waiting b {
    background: var(--yellow-line);
    color: #1b1c1e;
    border-radius: 3px;
    padding: 1px 7px;
    margin-right: 6px;
    font-size: 12px;
  }

  .fine {
    margin-top: 10px;
    color: var(--green-text);
    font-weight: 600;
    font-size: 13px;
  }

  .compact {
    padding: 10px 14px 10px;
  }

  .compact .node {
    padding: 6px 10px;
  }

  .compact .node .label {
    font-size: 14px;
  }
</style>
