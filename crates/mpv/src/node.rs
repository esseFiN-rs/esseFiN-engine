use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

use crate::ffi::{self, mpv_node, mpv_node_list, mpv_node_u};
use crate::{Error, Result};

/// An owned mpv value (mirror of `mpv_node`).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Node {
    #[default]
    None,
    String(String),
    Flag(bool),
    Int(i64),
    Double(f64),
    Array(Vec<Node>),
    Map(BTreeMap<String, Node>),
    Bytes(Vec<u8>),
}

impl Node {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Node::String(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Node::Double(d) => Some(d),
            Node::Int(i) => Some(i as f64),
            Node::Flag(b) => Some(b as i64 as f64),
            Node::String(ref s) => s.parse().ok(),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Node::Int(i) => Some(i),
            Node::Double(d) => Some(d as i64),
            Node::Flag(b) => Some(b as i64),
            Node::String(ref s) => s.parse().ok(),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Node::Flag(b) => Some(b),
            Node::Int(i) => Some(i != 0),
            Node::String(ref s) => match s.as_str() {
                "yes" | "true" => Some(true),
                "no" | "false" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Node]> {
        match self {
            Node::Array(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_map(&self) -> Option<&BTreeMap<String, Node>> {
        match self {
            Node::Map(m) => Some(m),
            _ => None,
        }
    }
    /// Look up a key in a map node.
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.as_map().and_then(|m| m.get(key))
    }
    pub fn is_none(&self) -> bool {
        matches!(self, Node::None)
    }

    /// Convert to JSON (handy for logging and generic consumers).
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value;
        match self {
            Node::None => Value::Null,
            Node::String(s) => Value::String(s.clone()),
            Node::Flag(b) => Value::Bool(*b),
            Node::Int(i) => Value::from(*i),
            Node::Double(d) => serde_json::Number::from_f64(*d).map(Value::Number).unwrap_or(Value::Null),
            Node::Array(a) => Value::Array(a.iter().map(Node::to_json).collect()),
            Node::Map(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
            Node::Bytes(b) => Value::Array(b.iter().map(|x| Value::from(*x)).collect()),
        }
    }

    pub fn from_json(v: &serde_json::Value) -> Node {
        use serde_json::Value;
        match v {
            Value::Null => Node::None,
            Value::Bool(b) => Node::Flag(*b),
            Value::Number(n) => n.as_i64().map(Node::Int).unwrap_or_else(|| Node::Double(n.as_f64().unwrap_or(0.0))),
            Value::String(s) => Node::String(s.clone()),
            Value::Array(a) => Node::Array(a.iter().map(Node::from_json).collect()),
            Value::Object(o) => Node::Map(o.iter().map(|(k, v)| (k.clone(), Node::from_json(v))).collect()),
        }
    }

    /// # Safety
    /// `raw` must be a valid mpv_node.
    pub(crate) unsafe fn from_raw(raw: &mpv_node) -> Node {
        unsafe {
            match raw.format {
                ffi::MPV_FORMAT_STRING | ffi::MPV_FORMAT_OSD_STRING => Node::String(cstr_lossy(raw.u.string)),
                ffi::MPV_FORMAT_FLAG => Node::Flag(raw.u.flag != 0),
                ffi::MPV_FORMAT_INT64 => Node::Int(raw.u.int64),
                ffi::MPV_FORMAT_DOUBLE => Node::Double(raw.u.double_),
                ffi::MPV_FORMAT_NODE_ARRAY => {
                    let l = &*raw.u.list;
                    Node::Array((0..l.num.max(0) as usize).map(|i| Node::from_raw(&*l.values.add(i))).collect())
                }
                ffi::MPV_FORMAT_NODE_MAP => {
                    let l = &*raw.u.list;
                    Node::Map(
                        (0..l.num.max(0) as usize)
                            .map(|i| (cstr_lossy(*l.keys.add(i)), Node::from_raw(&*l.values.add(i))))
                            .collect(),
                    )
                }
                ffi::MPV_FORMAT_BYTE_ARRAY => {
                    let ba = &*raw.u.ba;
                    if ba.data.is_null() {
                        Node::Bytes(Vec::new())
                    } else {
                        Node::Bytes(std::slice::from_raw_parts(ba.data as *const u8, ba.size).to_vec())
                    }
                }
                _ => Node::None,
            }
        }
    }

    /// Decode the `data` of a property event/reply with the given format.
    pub(crate) unsafe fn from_property(format: c_int, data: *mut c_void) -> Node {
        if data.is_null() {
            return Node::None;
        }
        unsafe {
            match format {
                ffi::MPV_FORMAT_NODE => Node::from_raw(&*(data as *const mpv_node)),
                ffi::MPV_FORMAT_STRING | ffi::MPV_FORMAT_OSD_STRING => {
                    Node::String(cstr_lossy(*(data as *const *const c_char)))
                }
                ffi::MPV_FORMAT_FLAG => Node::Flag(*(data as *const c_int) != 0),
                ffi::MPV_FORMAT_INT64 => Node::Int(*(data as *const i64)),
                ffi::MPV_FORMAT_DOUBLE => Node::Double(*(data as *const f64)),
                _ => Node::None,
            }
        }
    }
}

unsafe fn cstr_lossy(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

pub(crate) fn zeroed() -> mpv_node {
    mpv_node { u: mpv_node_u { int64: 0 }, format: ffi::MPV_FORMAT_NONE }
}

macro_rules! from_impl {
    ($t:ty, $v:ident => $e:expr) => {
        impl From<$t> for Node {
            fn from($v: $t) -> Node {
                $e
            }
        }
    };
}
from_impl!(bool, v => Node::Flag(v));
from_impl!(i64, v => Node::Int(v));
from_impl!(i32, v => Node::Int(v as i64));
from_impl!(u32, v => Node::Int(v as i64));
from_impl!(f64, v => Node::Double(v));
from_impl!(f32, v => Node::Double(v as f64));
from_impl!(String, v => Node::String(v));
from_impl!(&str, v => Node::String(v.to_owned()));
from_impl!(&String, v => Node::String(v.clone()));
impl<T: Into<Node>> From<Vec<T>> for Node {
    fn from(v: Vec<T>) -> Node {
        Node::Array(v.into_iter().map(Into::into).collect())
    }
}

/// Owns the C allocations backing an `mpv_node` tree built from a [`Node`].
pub(crate) struct NodeHolder {
    root: Box<mpv_node>,
    strings: Vec<CString>,
    /// Boxed: mpv holds their addresses, and the outer list grows.
    #[allow(clippy::vec_box)]
    lists: Vec<Box<mpv_node_list>>,
    values: Vec<Vec<mpv_node>>,
    keys: Vec<Vec<*mut c_char>>,
    bytes: Vec<(Box<ffi::mpv_byte_array>, Vec<u8>)>,
}

impl NodeHolder {
    pub(crate) fn new(node: &Node) -> Result<Self> {
        let mut h = NodeHolder {
            root: Box::new(zeroed()),
            strings: Vec::new(),
            lists: Vec::new(),
            values: Vec::new(),
            keys: Vec::new(),
            bytes: Vec::new(),
        };
        let root = h.build(node)?;
        *h.root = root;
        Ok(h)
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut mpv_node {
        &mut *self.root
    }

    fn build(&mut self, node: &Node) -> Result<mpv_node> {
        Ok(match node {
            Node::None => zeroed(),
            Node::String(s) => {
                let c = CString::new(s.as_str()).map_err(|_| Error::Nul)?;
                let p = c.as_ptr() as *mut c_char;
                self.strings.push(c);
                mpv_node { u: mpv_node_u { string: p }, format: ffi::MPV_FORMAT_STRING }
            }
            Node::Flag(b) => mpv_node { u: mpv_node_u { flag: *b as c_int }, format: ffi::MPV_FORMAT_FLAG },
            Node::Int(i) => mpv_node { u: mpv_node_u { int64: *i }, format: ffi::MPV_FORMAT_INT64 },
            Node::Double(d) => mpv_node { u: mpv_node_u { double_: *d }, format: ffi::MPV_FORMAT_DOUBLE },
            Node::Array(items) => {
                let vals = items.iter().map(|n| self.build(n)).collect::<Result<Vec<_>>>()?;
                self.list(vals, None, ffi::MPV_FORMAT_NODE_ARRAY)
            }
            Node::Map(m) => {
                let mut vals = Vec::with_capacity(m.len());
                let mut keys = Vec::with_capacity(m.len());
                for (k, v) in m {
                    let c = CString::new(k.as_str()).map_err(|_| Error::Nul)?;
                    keys.push(c.as_ptr() as *mut c_char);
                    self.strings.push(c);
                    vals.push(self.build(v)?);
                }
                self.list(vals, Some(keys), ffi::MPV_FORMAT_NODE_MAP)
            }
            Node::Bytes(b) => {
                let mut data = b.clone();
                let mut ba = Box::new(ffi::mpv_byte_array { data: data.as_mut_ptr() as *mut c_void, size: data.len() });
                let p = &mut *ba as *mut ffi::mpv_byte_array;
                self.bytes.push((ba, data));
                mpv_node { u: mpv_node_u { ba: p }, format: ffi::MPV_FORMAT_BYTE_ARRAY }
            }
        })
    }

    fn list(&mut self, mut vals: Vec<mpv_node>, keys: Option<Vec<*mut c_char>>, format: c_int) -> mpv_node {
        let num = vals.len() as c_int;
        let values_ptr = vals.as_mut_ptr();
        self.values.push(vals);
        let keys_ptr = match keys {
            Some(mut k) => {
                let p = k.as_mut_ptr();
                self.keys.push(k);
                p
            }
            None => ptr::null_mut(),
        };
        let mut l = Box::new(mpv_node_list { num, values: values_ptr, keys: keys_ptr });
        let p = &mut *l as *mut mpv_node_list;
        self.lists.push(l);
        mpv_node { u: mpv_node_u { list: p }, format }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_through_raw() {
        let mut m = BTreeMap::new();
        m.insert("a".to_string(), Node::Int(3));
        m.insert("b".to_string(), Node::Array(vec![Node::from("x"), Node::Flag(true), Node::Double(1.5)]));
        m.insert("c".to_string(), Node::Bytes(vec![1, 2, 3]));
        let n = Node::Map(m);
        let mut h = NodeHolder::new(&n).unwrap();
        let back = unsafe { Node::from_raw(&*h.as_mut_ptr()) };
        assert_eq!(n, back);
    }

    #[test]
    fn json_conversion() {
        let v = serde_json::json!({"x": [1, 2.5, "s", true, null]});
        assert_eq!(Node::from_json(&v).to_json(), v);
    }

    #[test]
    fn coercions() {
        assert_eq!(Node::from("yes").as_bool(), Some(true));
        assert_eq!(Node::Int(5).as_f64(), Some(5.0));
        assert_eq!(Node::Double(2.9).as_i64(), Some(2));
    }
}
