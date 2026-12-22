//! The file of iALS vectors (DESIGN 4.2.18).

use crate::RankError;
use sn_core::Id;

pub const MAX_DIM: usize = 1024;

/// The largest vector file `load` reads, 256 MiB: about a million rows of 64 values.
pub const MAX_VECTOR_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// The largest absolute value of a component. The graph index computes in f32, whose products
/// overflow far above this; iALS factors are of the order of one.
pub(crate) const MAX_ABS: f32 = 1.0e6;

const MAGIC: &[u8; 4] = b"SNV1";
const HEADER: usize = 16;

/// Rows in ascending id order, `dim` finite f32 each, none all zero.
#[derive(Clone, Debug, PartialEq)]
pub struct VectorSet {
    dim: usize,
    ids: Vec<Id>,
    data: Vec<f32>,
}

fn err(text: impl Into<String>) -> RankError {
    RankError::Vectors(text.into())
}

/// True when `v` can be a vector or a query of dimension `dim`: right length, finite, within
/// `MAX_ABS`, and with a direction.
pub(crate) fn usable(v: &[f32], dim: usize) -> bool {
    v.len() == dim
        && v.iter().all(|x| x.is_finite() && x.abs() <= MAX_ABS)
        && v.iter().any(|x| *x != 0.0)
}

impl VectorSet {
    pub fn new(dim: usize) -> Result<VectorSet, RankError> {
        if dim == 0 || dim > MAX_DIM {
            return Err(err(format!(
                "dimension {dim} is not between 1 and {MAX_DIM}"
            )));
        }
        Ok(VectorSet {
            dim,
            ids: Vec::new(),
            data: Vec::new(),
        })
    }

    pub fn push(&mut self, id: Id, v: &[f32]) -> Result<(), RankError> {
        if v.len() != self.dim {
            return Err(err(format!(
                "row {id} has {} values, the set has {}",
                v.len(),
                self.dim
            )));
        }
        if !usable(v, self.dim) {
            return Err(err(format!(
                "row {id} is not finite, is over {MAX_ABS} in size, or is all zero"
            )));
        }
        if self.ids.last().is_some_and(|last| *last >= id) {
            return Err(err(format!(
                "row {id} does not come after the row before it"
            )));
        }
        self.ids.push(id);
        self.data.extend_from_slice(v);
        Ok(())
    }

    pub fn get(&self, id: Id) -> Option<&[f32]> {
        self.at(self.ids.binary_search(&id).ok()?)
    }

    /// The row at a position, in ascending id order.
    pub(crate) fn at(&self, row: usize) -> Option<&[f32]> {
        self.data.get(row * self.dim..(row + 1) * self.dim)
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<VectorSet, RankError> {
        let head = bytes
            .get(..HEADER)
            .ok_or_else(|| err("the file is shorter than its header"))?;
        if head.get(..4) != Some(MAGIC.as_slice()) {
            return Err(err("the file does not start with SNV1"));
        }
        let dim = head
            .get(4..8)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(u32::from_le_bytes)
            .unwrap_or(0) as usize;
        let count = head
            .get(8..16)
            .and_then(|b| <[u8; 8]>::try_from(b).ok())
            .map(u64::from_le_bytes)
            .unwrap_or(0);
        let mut set = VectorSet::new(dim)?;
        let row = 8 + 4 * dim;
        let body = bytes.len() - HEADER;
        let want = usize::try_from(count).ok().and_then(|c| c.checked_mul(row));
        if want != Some(body) {
            return Err(err(format!(
                "the file holds {body} bytes of rows, {count} rows of {dim} values need another size"
            )));
        }
        let count = body / row;
        set.ids.reserve(count);
        set.data.reserve(count * dim);
        let mut values = vec![0.0f32; dim];
        for chunk in bytes.get(HEADER..).unwrap_or_default().chunks_exact(row) {
            let (id, rest) = chunk.split_at(8);
            let id =
                i64::from_le_bytes(<[u8; 8]>::try_from(id).map_err(|_| err("a row id was cut"))?);
            let (words, _) = rest.as_chunks::<4>();
            for (slot, w) in values.iter_mut().zip(words) {
                *slot = f32::from_le_bytes(*w);
            }
            set.push(Id::from_i64(id), &values)?;
        }
        Ok(set)
    }

    pub fn load(path: &std::path::Path) -> Result<VectorSet, RankError> {
        use std::io::Read;
        let io = |e: std::io::Error| RankError::Io(format!("{}: {e}", path.display()));
        let over = |len: u64| {
            err(format!(
                "the vector file is {len} bytes or more, over the limit of {MAX_VECTOR_FILE_BYTES} bytes"
            ))
        };
        let file = std::fs::File::open(path).map_err(io)?;
        let len = file.metadata().map_err(io)?.len();
        if len > MAX_VECTOR_FILE_BYTES {
            return Err(over(len));
        }
        // the size said above can be out of date: read one byte past the limit and no more
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        file.take(MAX_VECTOR_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() as u64 > MAX_VECTOR_FILE_BYTES {
            return Err(over(bytes.len() as u64));
        }
        VectorSet::from_bytes(&bytes)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + self.ids.len() * (8 + 4 * self.dim));
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(self.dim as u32).to_le_bytes());
        out.extend_from_slice(&(self.ids.len() as u64).to_le_bytes());
        for (id, row) in self.rows() {
            out.extend_from_slice(&id.as_i64().to_le_bytes());
            for v in row {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out
    }

    /// The rows in ascending id order.
    pub(crate) fn rows(&self) -> impl Iterator<Item = (Id, &[f32])> {
        self.ids
            .iter()
            .copied()
            .zip(self.data.chunks_exact(self.dim))
    }
}
