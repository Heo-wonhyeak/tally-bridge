// node --test tests/ 로 실행한다(Node 22.18+ 는 .ts 를 그대로 읽는다).
import { test } from "node:test";
import assert from "node:assert/strict";
import { tallyNumberInput } from "../src/lib/input.ts";

test("type=number 입력란이 주는 숫자와 null 을 받는다(R5: trim 예외 없음)", () => {
  assert.equal(tallyNumberInput(3), 3);
  assert.equal(tallyNumberInput(null), null);
  assert.equal(tallyNumberInput(undefined), null);
});

test("문자열도 같은 뜻으로 읽는다", () => {
  assert.equal(tallyNumberInput(" 12 "), 12);
  assert.equal(tallyNumberInput(""), null);
  assert.equal(tallyNumberInput("   "), null);
});

test("범위 밖·정수가 아님·숫자가 아님은 잘못된 입력", () => {
  for (const bad of [0, 41, 2.5, -1, NaN, "abc", "3x", {}, true]) {
    assert.equal(tallyNumberInput(bad), undefined, String(bad));
  }
  assert.equal(tallyNumberInput(40), 40);
  assert.equal(tallyNumberInput(1), 1);
});
