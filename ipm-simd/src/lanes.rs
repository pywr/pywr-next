use std::fmt::Debug;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};
use wide::f64x4;

/// A group of `f64` values that are operated on together, one per linear program.
///
/// The interior point kernel is written once against this trait. With `f64` it solves one
/// program at a time, which is the reference to test against; with [`f64x4`] it solves four.
pub trait Lanes:
    Copy
    + Debug
    + Send
    + Sync
    + 'static
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
    + AddAssign
    + SubAssign
    + Sum<Self>
{
    /// The number of values in the group.
    const LANES: usize;

    /// The same value in every lane.
    fn splat(value: f64) -> Self;

    /// A group with the value of `f(lane)` in each lane.
    fn from_fn(f: impl FnMut(usize) -> f64) -> Self;

    /// The value in one lane.
    fn lane(self, lane: usize) -> f64;

    /// The larger of each pair of lanes. The result is unspecified where either is NaN.
    fn max(self, other: Self) -> Self;

    /// The smaller of each pair of lanes. The result is unspecified where either is NaN.
    fn min(self, other: Self) -> Self;

    fn sqrt(self) -> Self;

    /// In each lane, `if_true` where `self <= other` and `if_false` otherwise, including where
    /// either is NaN.
    fn select_le(self, other: Self, if_true: Self, if_false: Self) -> Self;

    fn abs(self) -> Self;
}

impl Lanes for f64 {
    const LANES: usize = 1;

    #[inline]
    fn splat(value: f64) -> Self {
        value
    }

    #[inline]
    fn from_fn(mut f: impl FnMut(usize) -> f64) -> Self {
        f(0)
    }

    #[inline]
    fn lane(self, _lane: usize) -> f64 {
        self
    }

    #[inline]
    fn max(self, other: Self) -> Self {
        f64::max(self, other)
    }

    #[inline]
    fn min(self, other: Self) -> Self {
        f64::min(self, other)
    }

    #[inline]
    fn sqrt(self) -> Self {
        f64::sqrt(self)
    }

    #[inline]
    fn select_le(self, other: Self, if_true: Self, if_false: Self) -> Self {
        if self <= other { if_true } else { if_false }
    }

    #[inline]
    fn abs(self) -> Self {
        f64::abs(self)
    }
}

impl Lanes for f64x4 {
    const LANES: usize = 4;

    #[inline]
    fn splat(value: f64) -> Self {
        f64x4::splat(value)
    }

    #[inline]
    fn from_fn(f: impl FnMut(usize) -> f64) -> Self {
        f64x4::from(std::array::from_fn::<f64, 4, _>(f))
    }

    #[inline]
    fn lane(self, lane: usize) -> f64 {
        self.as_array()[lane]
    }

    // The `fast_` forms do not handle NaN, which costs several times as much without AVX.
    #[inline]
    fn max(self, other: Self) -> Self {
        f64x4::fast_max(self, other)
    }

    #[inline]
    fn min(self, other: Self) -> Self {
        f64x4::fast_min(self, other)
    }

    #[inline]
    fn sqrt(self) -> Self {
        f64x4::sqrt(self)
    }

    #[inline]
    fn select_le(self, other: Self, if_true: Self, if_false: Self) -> Self {
        self.simd_le(other).select(if_true, if_false)
    }

    #[inline]
    fn abs(self) -> Self {
        f64x4::abs(self)
    }
}
