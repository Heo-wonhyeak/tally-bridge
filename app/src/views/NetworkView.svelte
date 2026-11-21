<!-- 네트워크: 탈리가 이 PC를 찾아오는 주소, 접속을 받는 상태, 권한 안내. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { showRadio } from "../lib/controls";
  import { tallyLanAddress } from "../lib/domain";
  import { app } from "../lib/state.svelte";
  import { addrSignature } from "../lib/warnings";
  import Banner from "../components/Banner.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";

  const snap = $derived(app.snapshot!);
  // 'PC 두 대 연결' 화면과 같은 판정(Tailscale·자동 할당·지금 없는 주소는 탈리에 넣을 값이 아니다).
  const lan = $derived(tallyLanAddress(snap));
  const relay = $derived(lan.ip);
  const socket = $derived(snap.server.socket);
  const addrs = $derived(snap.network.addrs.filter((addr) => !addr.link_local));
  const ipChanged = $derived(snap.network.changed_since_start && app.ackedAddrs !== addrSignature(snap));
  let guideOs = $state<"mac" | "win">(app.info?.platform === "windows" ? "win" : "mac");

  async function copy(value: string) {
    const ok = await app.run(() => api.copy(value));
    if (ok !== undefined) app.showToast(`${value} 을(를) 복사했습니다`);
  }

  function chooseBind(ip: string) {
    // 화면 사본(초당 몇 번 갱신)으로 '같은 값'이라 버리지 않는다: 직전에 고른 다른 값이 아직 반영되지 않았을 수 있다.
    // 라디오는 실제로 바뀔 때만 부르고, 엔진은 같은 값이면 아무것도 바꾸지 않는다.
    // 확인창을 연 때의 받을 네트워크(그 사이 바뀌었으면 엔진이 거부). 취소·실패하면 표시를 실제 값으로 되돌린다.
    const actual = () => app.snapshot?.server.requested_bind_ip ?? app.snapshot?.server.bind_ip ?? "0.0.0.0";
    const from = actual();
    app.confirm = {
      cancel: () => showRadio("bind", actual()),
      title: "탈리 접속을 받을 네트워크를 바꿀까요?",
      lines: [
        ip === "0.0.0.0" ? "모든 네트워크에서 탈리 접속을 받습니다." : `${ip} 으로 오는 탈리 접속만 받습니다.`,
        "바꾸는 순간 탈리가 잠깐 끊겼다가 5초 안에 스스로 다시 붙습니다. 방송 중에는 바꾸지 마세요.",
      ],
      confirm: "받을 네트워크 바꾸기",
      run: async () => {
        const ok = await app.run(() => api.setBind(ip, from));
        if (ok === undefined) showRadio("bind", actual());
      },
    };
  }

  const bindHelp: Record<string, string[]> = {
    addr_in_use: [
      "이 PC의 다른 프로그램이 UDP 9910 포트를 이미 쓰고 있습니다. TallyBridge가 두 개 떠 있거나, ATEM 시뮬레이터·다른 탈리 중계 프로그램이 켜져 있을 때 생깁니다.",
      "다른 탈리 중계 프로그램이나 ATEM 시뮬레이터를 끕니다.",
      "그래도 같으면 컴퓨터를 다시 켭니다.",
    ],
    addr_not_available: [
      "탈리를 받기로 한 주소가 지금 이 PC에 없습니다(네트워크 선이 빠졌거나 주소가 바뀜).",
      "아래 '탈리 접속을 받을 네트워크'를 '모든 네트워크'로 바꿉니다.",
      "또는 PC의 네트워크 연결과 주소를 확인합니다.",
    ],
    permission_denied: [
      "권한이 없어 포트를 열 수 없습니다. 방화벽·보안 프로그램이 막고 있거나, 윈도우에서는 다른 프로그램이 포트를 독점한 경우에도 생깁니다.",
      "아래 권한 안내대로 방화벽에서 TallyBridge를 허용합니다.",
      "보안 프로그램이 있으면 TallyBridge를 예외로 추가합니다.",
    ],
    other: ["포트를 열지 못했습니다.", "컴퓨터를 다시 켠 뒤에도 같으면 로그 폴더의 파일을 관리자에게 전달합니다.", ""],
  };

  const macSteps = [
    "시스템 설정 → 네트워크에서 쓰는 연결(이더넷 또는 Wi-Fi)을 고릅니다.",
    "'세부사항…' → 'TCP/IP'를 엽니다.",
    "'IPv4 구성'을 '수동으로'로 바꾸고 IP 주소(지금 주소), 서브넷 마스크(보통 255.255.255.0), 라우터(공유기 주소)를 넣습니다.",
    "'확인'을 누르고, 이 화면의 주소가 그 값으로 보이는지 확인합니다.",
  ];
  const winSteps = [
    "설정 → 네트워크 및 인터넷 → 이더넷(또는 Wi-Fi)을 엽니다.",
    "'IP 할당' 옆의 '편집'을 누르고 '수동'을 고릅니다.",
    "IPv4를 켜고 IP 주소(지금 주소), 서브넷 마스크(보통 255.255.255.0), 게이트웨이(공유기 주소)를 넣습니다.",
    "'저장'을 누르고, 이 화면의 주소가 그 값으로 보이는지 확인합니다.",
  ];
</script>

<h1>네트워크</h1>
<p class="lead">탈리가 이 PC를 찾아오는 주소와 접속 상태입니다.</p>
<WarnStrip skip={["ip", "bind"]} />

{#if ipChanged}
  <Banner kind="yellow" title="이 PC의 IP 주소가 바뀌었습니다">
    지금 주소: {addrs.map((a) => a.ip).join(", ") || "없음"}. 탈리에 예전 주소가 들어 있으면 접속하지 못합니다. PC의 주소를 고정해 두는 것을 권합니다.
    {#snippet actions()}
      <button class="btn slim" onclick={() => (app.modal = "staticip")}>고정 IP 안내 보기</button>
      <button class="btn slim" onclick={() => (app.ackedAddrs = addrSignature(snap))}>확인함</button>
    {/snippet}
  </Banner>
{/if}

<div class="panel" data-help="relay">
  <div class="sub">탈리 설정의 <b class="strong">ATEM switcher IP</b>에 넣을 값</div>
  <div class="spread">
    <div class="bigvalue" data-relay>{relay ?? "주소 없음"}</div>
    {#if relay}<button class="btn primary big" onclick={() => copy(relay)}>주소 복사</button>{/if}
  </div>
  {#if lan.problem}<p class="sub" style="margin:8px 0 0" data-relay-problem><span class="state bad">확인 필요</span> {lan.problem}</p>{/if}
  <p class="sub small" style="margin:8px 0 0">
    탈리는 진짜 ATEM이 아니라 이 PC에 접속합니다. 그래서 탈리에는 이 PC의 주소를 넣습니다. 이 주소가 바뀌면 탈리가 접속하지 못하므로 PC의 주소를 고정해 두세요.
    <button class="link" onclick={() => (app.modal = "staticip")}>고정 IP 안내 보기</button>
  </p>
</div>

<h2>이 PC의 주소</h2>
<div class="panel table">
  <table>
    <thead><tr><th>연결</th><th>IP 주소</th><th></th></tr></thead>
    <tbody>
      {#each addrs as addr (addr.name + addr.ip)}
        <tr>
          <td>{addr.name}</td>
          <td class="num">{addr.ip}/{addr.prefix_len}</td>
          <td style="text-align:right"><button class="btn slim" onclick={() => copy(addr.ip)}>복사</button></td>
        </tr>
      {:else}
        <tr><td colspan="3" class="sub">IPv4 주소가 없습니다. 네트워크 선이나 와이파이 연결을 확인하세요.</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<h2>탈리 접속 상태</h2>
<div class="panel" data-help="server-status">
  {#if socket.state === "bind_failed"}
    {@const help = bindHelp[socket.kind] ?? bindHelp.other!}
    <Banner kind="red" title="탈리 접속을 받을 수 없습니다 — UDP {snap.server.port} 포트">
      <p style="margin-top:6px"><b>원인</b>: {help[0]}</p>
      <p style="margin:0"><b>조치</b></p>
      <ol style="margin:0 0 10px;padding-left:22px">
        {#each help.slice(1).filter(Boolean) as step, i (i)}<li>{step}</li>{/each}
      </ol>
      <p class="small" style="margin:0">2초마다 다시 시도하고 있습니다. 원인이 없어지면 저절로 해결됩니다. (ATEM Software Control은 원인이 아닙니다.)</p>
      <p class="small sub" style="margin:6px 0 0">엔진 설명: {socket.message}</p>
    </Banner>
  {:else if socket.state === "listening"}
    <div class="state ok">탈리 접속을 받는 중 (UDP {snap.server.port})</div>
  {:else}
    <div class="state idle">탈리 접속 준비 중</div>
  {/if}
</div>

<h2>탈리 접속을 받을 네트워크</h2>
<div>
  <label class="choice" class:on={snap.server.bind_ip === "0.0.0.0"}>
    <input type="radio" name="bind" value="0.0.0.0" checked={snap.server.bind_ip === "0.0.0.0"} onchange={() => chooseBind("0.0.0.0")} />
    <span><b>모든 네트워크 (권장)</b><span class="sub small">유선과 와이파이 어디로 오든 받습니다.</span></span>
  </label>
  {#each addrs as addr (addr.name + addr.ip)}
    <label class="choice" class:on={snap.server.bind_ip === addr.ip}>
      <input type="radio" name="bind" value={addr.ip} checked={snap.server.bind_ip === addr.ip} onchange={() => chooseBind(addr.ip)} />
      <span><b>{addr.name} — {addr.ip}</b><span class="sub small">이 주소로 오는 접속만 받습니다.</span></span>
    </label>
  {/each}
</div>
<p class="sub small" style="margin-top:10px">바꾸면 탈리가 잠깐 끊겼다가 5초 안에 스스로 다시 붙습니다. 방송 중에는 바꾸지 마세요.</p>

<h2>권한 안내</h2>
<div class="panel" style="padding:8px 24px" data-help="permissions">
  <details open={app.info?.platform === "macos"}>
    <summary>맥: '로컬 네트워크' 권한</summary>
    <ol>
      <li>처음 실행할 때 "TallyBridge가 로컬 네트워크의 기기를 찾으려고 합니다"가 나오면 <b>허용</b>을 누릅니다.</li>
      <li>거부했다면 시스템 설정 → 개인정보 보호 및 보안 → 로컬 네트워크에서 TallyBridge를 켭니다.</li>
      <li>꺼져 있으면 ATEM 자동 검색이 되지 않고 탈리 접속도 막힐 수 있습니다.</li>
      <li>맥 방화벽(시스템 설정 → 네트워크 → 방화벽)을 켜 두었다면 '옵션'에서 TallyBridge를 '들어오는 연결 허용'으로 둡니다(탈리 UDP 9910, PC 두 대 연결 UDP 9911).</li>
    </ol>
  </details>
  <details open={app.info?.platform === "windows"}>
    <summary>윈도우: 방화벽 허용</summary>
    <ol>
      <li>처음 실행할 때 "Windows Defender 방화벽에서 일부 기능을 차단했습니다"가 나오면 <b>개인 네트워크</b>에 체크하고 <b>액세스 허용</b>을 누릅니다.</li>
      <li>놓쳤다면 Windows 보안 → 방화벽 및 네트워크 보호 → 방화벽에서 앱 허용에서 TallyBridge를 허용합니다.</li>
      <li>허용하지 않으면 탈리가 이 PC에 접속하지 못합니다(UDP 9910).</li>
      <li>PC 두 대 연결에서 보내는 PC(ATEM 쪽)는 UDP 9911도 받습니다. Tailscale 연결이 '공용 네트워크'로 잡혀 있으면 <b>공용</b>에도 체크합니다.</li>
    </ol>
  </details>
</div>

{#if app.modal === "staticip"}
  <div class="overlay" role="dialog" aria-modal="true" aria-label="PC의 IP 주소 고정하기">
    <div class="dialog wide">
      <h3>PC의 IP 주소 고정하기</h3>
      <p>
        <b>왜 필요한가요?</b> 탈리에는 이 PC의 주소가 저장돼 있습니다. 공유기가 PC에 다른 주소를 주면(재부팅·공유기 교체 뒤) 탈리가 PC를 찾지 못해 불이 들어오지 않습니다. PC의 주소를 고정하면 이런 일이 없습니다.
      </p>
      <div class="seg" style="margin-bottom:14px">
        <button class:on={guideOs === "mac"} onclick={() => (guideOs = "mac")}>맥</button>
        <button class:on={guideOs === "win"} onclick={() => (guideOs = "win")}>윈도우</button>
      </div>
      <ol style="margin:0 0 12px;padding-left:22px">
        {#each guideOs === "mac" ? macSteps : winSteps as step, i (i)}<li style="margin-bottom:6px">{step}</li>{/each}
      </ol>
      <div class="notice small">
        교회 내부망처럼 관리자가 있는 네트워크에서는 직접 바꾸지 말고, 관리자에게 "이 PC에 항상 같은 주소를 주도록(DHCP 예약)" 요청하세요. 지금 주소: <b>{relay ?? "없음"}</b>
      </div>
      <div class="actions"><button class="btn primary" onclick={() => (app.modal = null)}>닫기</button></div>
    </div>
  </div>
{/if}

<style>
  details {
    border-top: 1px solid var(--line);
    padding: 12px 0;
  }

  details:first-of-type {
    border-top: 0;
  }

  summary {
    cursor: pointer;
    font-weight: 600;
  }

  details ol {
    margin: 10px 0 0;
    padding-left: 22px;
  }
</style>
