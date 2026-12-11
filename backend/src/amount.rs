use crate::service::ServiceError;

/// 一律使用最小计费单位。现有 DECIMAL(38,18) 只提供 20 位整数容量，暂以该上限约束写入。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(u128);

impl Amount {
    pub const MAX: u128 = 99_999_999_999_999_999_999;

    pub fn parse(text: &str) -> Result<Self, ServiceError> {
        // 金额按最小单位的整数文本处理，拒绝小数、符号和科学计数法，避免浮点误差。
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(ServiceError::invalid("金额必须是最小单位的无符号整数文本"));
        }
        if text.len() > 1 && text.starts_with('0') {
            return Err(ServiceError::invalid("金额不能包含前导零"));
        }
        let value = text
            .parse::<u128>()
            .map_err(|_| ServiceError::invalid("金额超出支持范围"))?;
        if value > Self::MAX {
            return Err(ServiceError::invalid("金额超出数据库允许范围"));
        }
        Ok(Self(value))
    }

    pub fn value(self) -> u128 {
        self.0
    }

    pub fn checked_add(self, other: Self) -> Result<Self, ServiceError> {
        // 累计步骤报价也必须检查溢出和数据库容量，不能让超大值绕过预算。
        let total = self
            .0
            .checked_add(other.0)
            .filter(|value| *value <= Self::MAX)
            .ok_or_else(|| ServiceError::invalid("金额累计溢出"))?;
        Ok(Self(total))
    }
}

/// MySQL 可能把整数输出成带 18 个小数位的文本，只允许去掉全零小数。
pub(crate) fn read_database_amount(text: &str) -> Result<String, ServiceError> {
    let (integer, fraction) = text.split_once('.').unwrap_or((text, ""));
    if !fraction.bytes().all(|byte| byte == b'0') {
        return Err(ServiceError::internal(
            "数据库金额含有非零小数，不能作为最小单位金额使用",
        ));
    }
    Ok(Amount::parse(integer)?.value().to_string())
}

#[cfg(test)]
mod tests {
    use super::{Amount, read_database_amount};

    #[test]
    fn rejects_float_exponent_sign_and_nan() {
        // 对照输入包含曾经会被浮点解析器接受的值。
        for value in ["NaN", "inf", "1e3", "1.5", "-1", "+1", " 1", "01"] {
            assert!(Amount::parse(value).is_err());
        }
        assert_eq!(
            Amount::parse("9007199254740993").unwrap().value(),
            9_007_199_254_740_993
        );
        assert_eq!(read_database_amount("2.000000000000000000").unwrap(), "2");
        assert!(read_database_amount("2.100000000000000000").is_err());
    }
}
