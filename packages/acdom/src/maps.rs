//! acrender: the hash tables of the document. Their keys are node ids and names from the page itself, asked for at every element of
//! a layout, so they are hashed fast and not against someone who picks keys that collide.

use rustc_hash::FxBuildHasher;

pub type HashMap<K, V> = std::collections::HashMap<K, V, FxBuildHasher>;
pub type HashSet<T> = std::collections::HashSet<T, FxBuildHasher>;
