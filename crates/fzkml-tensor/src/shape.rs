/// Most dimensions.
pub const MAX_RANK: usize = 4;
/// Most elements.
pub const MAX_ELEMENTS: usize = 1 << 22;

/// What is wrong with some dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeError {
    /// None, or more than [`MAX_RANK`].
    Rank,
    /// One is zero.
    Empty,
    /// The product is over [`MAX_ELEMENTS`].
    TooLarge,
}

/// From 1 to [`MAX_RANK`] dimensions, none of them zero, with at most
/// [`MAX_ELEMENTS`] elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    dims: [usize; MAX_RANK],
    rank: usize,
    elements: usize,
}

impl Shape {
    /// The shape with these dimensions.
    pub fn new(dims: &[usize]) -> Result<Shape, ShapeError> {
        let mut out = [1; MAX_RANK];
        if dims.is_empty() {
            return Err(ShapeError::Rank);
        }
        out.get_mut(..dims.len())
            .ok_or(ShapeError::Rank)?
            .copy_from_slice(dims);
        if dims.contains(&0) {
            return Err(ShapeError::Empty);
        }
        let elements = dims
            .iter()
            .try_fold(1usize, |n, &d| n.checked_mul(d))
            .filter(|&n| n <= MAX_ELEMENTS)
            .ok_or(ShapeError::TooLarge)?;
        Ok(Shape {
            dims: out,
            rank: dims.len(),
            elements,
        })
    }

    /// The dimensions.
    #[must_use]
    pub fn dims(&self) -> &[usize] {
        &self.dims[..self.rank]
    }

    /// Their product.
    #[must_use]
    pub fn elements(&self) -> usize {
        self.elements
    }
}
