// 선택 표시를 실제 값으로 되돌리기. 라디오·체크박스·선택 상자는 사용자가 누르는 순간 표시가 바뀐다. 확인창을
// 취소하거나 명령이 실패하면 실제 값은 그대로인데, 화면 값(스냅샷)이 이전과 같아서 Svelte가 표시를 다시 쓰지 않는다
// (그대로 두면 바뀐 것처럼 보이고 같은 항목을 다시 눌러도 change가 일어나지 않는다). 그래서 직접 되돌린다.

/** 이름이 `name`인 라디오 묶음에서 값이 `value`인 것만 선택된 것으로 표시한다. */
export function showRadio(name: string, value: string) {
  for (const radio of document.querySelectorAll<HTMLInputElement>(`input[type="radio"][name="${name}"]`)) {
    radio.checked = radio.value === value;
  }
}

/** 이벤트를 일으킨 체크박스·선택 상자를 실제 값으로 되돌린다. */
export function showValue(element: HTMLInputElement | HTMLSelectElement, value: string | boolean) {
  if (element instanceof HTMLInputElement && element.type === "checkbox") element.checked = value === true;
  else element.value = String(value);
}
