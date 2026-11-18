//! 비밀번호를 담는 타입.
//!
//! `Debug`는 값을 가리고, `Display`와 `Serialize`는 아예 구현하지 않는다. 그래서 로그 매크로나
//! `serde_json::to_string`으로는 비밀번호가 새지 않는다. 평문이 필요한 곳(전송 본문, 사용자가
//! 고른 "비밀번호 포함" 내보내기)은 [`Secret::expose`]를 직접 불러야 한다.

use std::fmt;

use serde::de::{self, Deserializer, Visitor};
use serde::Deserialize;

/// 와이파이 비밀번호 같은 비밀 값.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// 평문으로 만든다.
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// 평문을 꺼낸다. 로그·오류 메시지·화면에 넣지 않는다.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// 빈 값인지.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

struct SecretVisitor;

/// 형식이 틀린 값이 오류 메시지에 그대로 실리지 않게 하는 오류.
fn not_a_string<E: de::Error>() -> E {
    E::custom("비밀번호는 문자열이어야 합니다")
}

impl Visitor<'_> for SecretVisitor {
    type Value = Secret;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("비밀번호 문자열")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Secret, E> {
        Ok(Secret(v.to_string()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Secret, E> {
        Ok(Secret(v))
    }

    // serde 기본 구현은 "invalid type: integer `1234`"처럼 값을 메시지에 넣는다.
    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Secret, E> {
        Err(not_a_string())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Secret, E> {
        Err(not_a_string())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Secret, E> {
        Err(not_a_string())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Secret, E> {
        Err(not_a_string())
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `deserialize_string`은 serde_json이 형식 오류 메시지에 값을 넣는다. `deserialize_any`로
        // 받아 위의 visit_* 가 값 없는 오류를 내게 한다(이 크레이트는 JSON만 쓴다).
        deserializer.deserialize_any(SecretVisitor)
    }
}

/// 직렬화한 JSON 객체에 비밀번호를 평문으로 넣는다(사용자가 포함을 고른 경우에만 부른다).
pub(crate) fn insert_plain(object: &mut serde_json::Value, key: &str, secret: &Secret) -> bool {
    match object.as_object_mut() {
        Some(map) => {
            map.insert(
                key.to_string(),
                serde_json::Value::String(secret.expose().to_string()),
            );
            true
        }
        None => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_value() {
        let secret = Secret::new("hunter2-secret");
        let text = format!("{secret:?} {:?}", Some(&secret));
        assert!(!text.contains("hunter2"));
        assert!(text.contains("***"));
    }

    #[test]
    fn deserializes_from_string_only() {
        let secret: Secret = serde_json::from_str("\"pa ss\"").unwrap();
        assert_eq!(secret.expose(), "pa ss");

        let err = serde_json::from_str::<Secret>("12345678").unwrap_err();
        assert!(!err.to_string().contains("12345678"), "{err}");
        let err = serde_json::from_str::<Secret>("true").unwrap_err();
        assert!(err.to_string().contains("문자열"), "{err}");
    }
}
