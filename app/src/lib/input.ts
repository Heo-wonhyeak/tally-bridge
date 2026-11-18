// 입력란 값 해석. 화면 밖에서도 시험할 수 있게 다른 모듈을 가져오지 않는다.

/** 탈리 번호의 최댓값(장소 프로필과 같다). */
export const MAX_TALLY_NO = 40;

/**
 * '번호(선택)' 입력란의 값을 탈리 번호로 바꾼다.
 *
 * `type="number"` 입력란에 `bind:value`를 쓰면 Svelte가 숫자(입력함) 또는 `null`(비움)을 준다.
 * 문자열이 와도 같은 뜻으로 읽는다.
 * - 비었으면 `null`(번호를 확인하지 않는다).
 * - 1~40 정수면 그 번호.
 * - 그 밖(소수, 0, 41 이상, 숫자가 아님)이면 `undefined`(잘못된 입력).
 */
export function tallyNumberInput(value: unknown): number | null | undefined {
  if (value === null || value === undefined) return null;
  if (typeof value !== "number" && typeof value !== "string") return undefined;
  const text = String(value).trim();
  if (text === "") return null;
  const n = Number(text);
  return Number.isInteger(n) && n >= 1 && n <= MAX_TALLY_NO ? n : undefined;
}
