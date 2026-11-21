// 도움말 → 실제 화면 이동과 따라하기(강조 표시) 상태 바꾸기.
import { api } from "./api";
import { app } from "./state.svelte";
import { topicById, type HelpGo } from "./help";

/** 도움말 단계가 가리키는 화면을 연다. */
export function openScreen(go: HelpGo) {
  if (go.screen === "move") app.moveView = go.move ?? "home";
  if (go.linkSide) app.linkSide = go.linkSide;
  app.go(go.screen);
}

/** 도움말 단계를 실제 화면에서 따라 하기 시작한다(그 단계의 화면으로 간다). */
export function startGuide(topicId: string, step: number) {
  const topic = topicById(topicId);
  const target = topic?.steps[step];
  if (!topic || !target) return;
  app.helpTopic = topicId;
  app.helpStep = step;
  app.guide = { topic: topicId, step };
  if (target.go) openScreen(target.go);
}

/** 따라하기 중 다른 단계로 옮긴다. 그 단계에 화면이 있으면 그 화면으로 간다. */
export function moveGuide(step: number) {
  const guide = app.guide;
  const topic = topicById(guide?.topic ?? null);
  const target = topic?.steps[step];
  if (!guide || !topic || !target) return;
  app.guide = { topic: guide.topic, step };
  app.helpStep = step;
  if (target.go) openScreen(target.go);
}

/** 따라하기를 끝내고 도움말 화면으로 돌아간다. */
export function backToHelp() {
  if (app.guide) {
    app.helpTopic = app.guide.topic;
    app.helpStep = app.guide.step;
  }
  app.guide = null;
  app.go("help");
}

/** 첫 실행 안내를 닫는다(다시 띄우지 않는다). */
export async function dismissOnboarding() {
  const ui = await app.run(() => api.dismissOnboarding());
  app.acceptUi(ui);
}
