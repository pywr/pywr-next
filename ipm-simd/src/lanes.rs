use fearless_simd::{Select, Simd, SimdBase, SimdFloat, f32x8, f64x8};
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// The number of linear programs solved together, one in each lane.
///
/// The width is the same at every SIMD level, so a program's result does not depend on the CPU:
/// on a CPU with narrower registers each operation is split into several instructions.
pub const LANES: usize = 8;

/// A group of [`LANES`] values that are operated on together, one per linear program.
///
/// The interior point kernel is written once against this trait, for each precision and each
/// SIMD level. A value carries the proof, its `Level`, that the instructions it uses are
/// available; creating a value from scalars needs that proof.
///
/// The constants depend on the precision: each is a value in the kernel's arithmetic that must be
/// representable.
pub trait Lanes:
    Copy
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
{
    /// The proof that the SIMD instructions are available.
    type Level: Copy + Send + Sync + 'static;
    /// The type of each lane.
    type Real: Copy + Default + Send + Sync + 'static;

    /// The smallest positive normal value.
    const MIN_POSITIVE: f64;
    /// The pivot given to a row whose pivot is exactly zero; see the factorisation.
    const SKIPPED_PIVOT: f64;
    /// The diagonal of the normal matrix for a row with neither bound.
    const FREE_ROW_DIAGONAL: f64;

    /// The same value in every lane.
    fn splat(level: Self::Level, value: f64) -> Self;

    /// A group with the value of `f(lane)` in each lane.
    fn from_fn(level: Self::Level, f: impl FnMut(usize) -> f64) -> Self;

    /// A group from the value of each lane.
    fn load(level: Self::Level, values: [Self::Real; LANES]) -> Self;

    /// The value of each lane.
    fn store(self) -> [Self::Real; LANES];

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

    /// Run `f` with the instructions of `level` enabled. The kernel's functions are inlined into
    /// `f`, so that they are compiled for those instructions.
    fn vectorize<R>(level: Self::Level, f: impl FnOnce() -> R) -> R;
}

impl<S: Simd> Lanes for f64x8<S> {
    type Level = S;
    type Real = f64;

    const MIN_POSITIVE: f64 = f64::MIN_POSITIVE;
    const SKIPPED_PIVOT: f64 = 1e128;
    const FREE_ROW_DIAGONAL: f64 = 1e100;

    #[inline(always)]
    fn splat(level: S, value: f64) -> Self {
        <f64x8<S> as SimdBase<S>>::splat(level, value)
    }

    #[inline(always)]
    fn from_fn(level: S, f: impl FnMut(usize) -> f64) -> Self {
        <f64x8<S> as SimdBase<S>>::from_fn(level, f)
    }

    #[inline(always)]
    fn load(level: S, values: [f64; LANES]) -> Self {
        <f64x8<S> as SimdBase<S>>::from_slice(level, &values)
    }

    #[inline(always)]
    fn store(self) -> [f64; LANES] {
        self.to_array()
    }

    #[inline(always)]
    fn lane(self, lane: usize) -> f64 {
        self[lane]
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        SimdBase::max(self, other)
    }

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        SimdBase::min(self, other)
    }

    #[inline(always)]
    fn sqrt(self) -> Self {
        SimdFloat::sqrt(self)
    }

    #[inline(always)]
    fn select_le(self, other: Self, if_true: Self, if_false: Self) -> Self {
        self.simd_le(other).select(if_true, if_false)
    }

    #[inline(always)]
    fn abs(self) -> Self {
        SimdBase::abs(self)
    }

    #[inline(always)]
    fn vectorize<R>(level: S, f: impl FnOnce() -> R) -> R {
        level.vectorize(f)
    }
}

/// A value of the kernel's arithmetic in single precision.
#[inline(always)]
fn to_f32(value: f64) -> f32 {
    value as f32
}

impl<S: Simd> Lanes for f32x8<S> {
    type Level = S;
    type Real = f32;

    const MIN_POSITIVE: f64 = f32::MIN_POSITIVE as f64;
    const SKIPPED_PIVOT: f64 = 1e30;
    const FREE_ROW_DIAGONAL: f64 = 1e30;

    #[inline(always)]
    fn splat(level: S, value: f64) -> Self {
        <f32x8<S> as SimdBase<S>>::splat(level, to_f32(value))
    }

    #[inline(always)]
    fn from_fn(level: S, mut f: impl FnMut(usize) -> f64) -> Self {
        <f32x8<S> as SimdBase<S>>::from_fn(level, |lane| to_f32(f(lane)))
    }

    #[inline(always)]
    fn load(level: S, values: [f32; LANES]) -> Self {
        <f32x8<S> as SimdBase<S>>::from_slice(level, &values)
    }

    #[inline(always)]
    fn store(self) -> [f32; LANES] {
        self.to_array()
    }

    #[inline(always)]
    fn lane(self, lane: usize) -> f64 {
        self[lane] as f64
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        SimdBase::max(self, other)
    }

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        SimdBase::min(self, other)
    }

    #[inline(always)]
    fn sqrt(self) -> Self {
        SimdFloat::sqrt(self)
    }

    #[inline(always)]
    fn select_le(self, other: Self, if_true: Self, if_false: Self) -> Self {
        self.simd_le(other).select(if_true, if_false)
    }

    #[inline(always)]
    fn abs(self) -> Self {
        SimdBase::abs(self)
    }

    #[inline(always)]
    fn vectorize<R>(level: S, f: impl FnOnce() -> R) -> R {
        level.vectorize(f)
    }
}
