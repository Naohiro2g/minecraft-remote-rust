//! Structured block specifications and block values (protocol 22+).

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, Visitor};
use serde::ser::Error as SerError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Scalar value allowed in a block's `state` map.
///
/// Only JSON native scalars (`bool`, `i64`, finite `f64`, `String`) are permitted.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockStateValue {
    /// Boolean property value.
    Bool(bool),
    /// Integer property value.
    Int(i64),
    /// Finite floating-point property value.
    Float(f64),
    /// String property value.
    String(String),
}

impl From<bool> for BlockStateValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i32> for BlockStateValue {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<i64> for BlockStateValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<f64> for BlockStateValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<&str> for BlockStateValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for BlockStateValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl Serialize for BlockStateValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bool(v) => serializer.serialize_bool(*v),
            Self::Int(v) => serializer.serialize_i64(*v),
            Self::Float(v) => {
                if v.is_finite() {
                    serializer.serialize_f64(*v)
                } else {
                    Err(S::Error::custom(
                        "block state float value must be finite (non-NaN, non-infinite)",
                    ))
                }
            }
            Self::String(v) => serializer.serialize_str(v),
        }
    }
}

struct BlockStateValueVisitor;

impl Visitor<'_> for BlockStateValueVisitor {
    type Value = BlockStateValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON scalar (boolean, integer, finite number, or string)")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(BlockStateValue::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(BlockStateValue::Int(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        i64::try_from(v)
            .map(BlockStateValue::Int)
            .map_err(|_| de::Error::custom("integer out of i64 range"))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        if v.is_finite() {
            Ok(BlockStateValue::Float(v))
        } else {
            Err(de::Error::custom("non-finite float in block state"))
        }
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(BlockStateValue::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(BlockStateValue::String(v))
    }
}

impl<'de> Deserialize<'de> for BlockStateValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(BlockStateValueVisitor)
    }
}

/// Input specification for `world.setBlock` and `world.setBlocks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockSpec {
    /// Block identifier (short vanilla ID such as `"gold_block"` or qualified `"minecraft:oak_log"`).
    pub block_id: String,
    /// Partial or empty block state property map.
    pub state: BTreeMap<String, BlockStateValue>,
}

impl BlockSpec {
    /// Creates a [`BlockSpec`] with an empty `state` map.
    #[must_use]
    pub fn new(block_id: impl Into<String>) -> Self {
        Self {
            block_id: block_id.into(),
            state: BTreeMap::new(),
        }
    }

    /// Inserts a state property and returns `self` for builder chaining.
    #[must_use]
    pub fn with_state(mut self, key: impl Into<String>, value: impl Into<BlockStateValue>) -> Self {
        self.state.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a state property in place.
    pub fn insert_state(
        &mut self,
        key: impl Into<String>,
        value: impl Into<BlockStateValue>,
    ) -> &mut Self {
        self.state.insert(key.into(), value.into());
        self
    }
}

impl From<&str> for BlockSpec {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for BlockSpec {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<BlockValue> for BlockSpec {
    fn from(value: BlockValue) -> Self {
        value.to_spec()
    }
}

impl From<&BlockValue> for BlockSpec {
    fn from(value: &BlockValue) -> Self {
        value.to_spec()
    }
}

/// Output value returned by `world.getBlock` and `world.getBlocks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockValue {
    /// Fully qualified block identifier (e.g., `"minecraft:oak_log"`).
    pub block_id: String,
    /// Full block state properties (empty map `{}` for stateless blocks).
    pub state: BTreeMap<String, BlockStateValue>,
}

impl BlockValue {
    /// Converts this [`BlockValue`] into a [`BlockSpec`] for symmetric `get` -> `set` usage.
    #[must_use]
    pub fn to_spec(&self) -> BlockSpec {
        BlockSpec {
            block_id: self.block_id.clone(),
            state: self.state.clone(),
        }
    }
}
