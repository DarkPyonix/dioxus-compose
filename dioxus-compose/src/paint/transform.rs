//! Turns a box's computed `transform` into a 2D or a 3D transform.
//!
//! The functions are the same pieces a browser multiplies: the individual
//! `translate`, `rotate` and `scale` properties first, in that order, then the `transform`
//! list. Percentages in a translation resolve against the box's own border box, and the
//! point the matrix is applied about is `transform-origin`.
//!
//! A transform that really is 3D (a rotation about x or y, a move or a scale in depth, a
//! perspective, a `matrix3d()` that is not flat) has no 2D form, and drawing a 2D guess of
//! it would put the box somewhere no browser does. Its functions, the 2D ones among them,
//! are multiplied into one 4x4 matrix instead, with the perspective inside it, and it is
//! reported as [`Moved::ThreeD`]. A 3D function whose arguments leave it flat
//! (`translateZ(0)`, `scale3d(2, 3, 1)`, `rotate3d(0, 0, 1, 30deg)`, `rotateZ()`) is the
//! 2D function it reduces to.
//!
//! A parent's `perspective` property reaches a child's 3D transform through
//! [`under_perspective`], which multiplies it in front of the child's matrix. A child whose
//! transform is 2D lies in the parent's plane, where a perspective moves nothing, so it
//! keeps its 2D transform.

use style::properties::ComputedValues;
use style::values::animated::{Animate, Procedure};
use style::values::computed::Length;
use style::values::computed::transform::{Matrix3D as StyleMatrix3D, TransformOperation};
use style::values::generics::transform::{
    GenericRotate, GenericScale, GenericTransformOperation as Operation, GenericTranslate,
};

use crate::paint::display_list::{
    Matrix2D, Matrix3D, Transform2D, Transform3D, TransformFunction, TransformFunction3D,
    product_3d,
};

/// What a box's `transform` asks of its drawing.
pub(crate) enum Moved {
    /// No transform, or one that leaves every point where it is.
    Nothing,
    /// A translation and nothing else: it changes where the box is drawn and nothing
    /// about its shape, so it is folded into the box's position.
    Translated(f32, f32),
    /// Any other 2D transform.
    Matrix(Transform2D),
    /// A 3D transform.
    ThreeD(Transform3D),
}

/// How `style`'s transform moves a box of `width` by `height`.
///
/// With `keep` set a translation is returned as a [`Moved::Matrix`] too. A renderer that
/// plays a transition of `transform` needs the translation as a transform, not folded into
/// a position it would have to animate separately.
pub(crate) fn moved(style: &ComputedValues, width: f32, height: f32, keep: bool) -> Moved {
    let Some(functions) = functions_of(style, width, height) else {
        return Moved::ThreeD(three_d(style, width, height));
    };
    let transform = Transform2D::new(functions, origin_of(style, width, height));
    // A transform a renderer plays an animation of is kept whole, even where it comes to
    // nothing: `rotate(360deg)` is the identity matrix and still a turn to animate to.
    if keep && !transform.functions.is_empty() {
        return Moved::Matrix(transform);
    }
    if transform.matrix.is_identity() {
        return Moved::Nothing;
    }
    if transform.matrix.is_translation() {
        return Moved::Translated(transform.matrix.e, transform.matrix.f);
    }
    Moved::Matrix(transform)
}

/// The functions of a box's `translate`, `rotate`, `scale` and `transform`, in the order a
/// browser applies them. `None` when any of them is 3D.
pub(crate) fn functions_of(
    style: &ComputedValues,
    width: f32,
    height: f32,
) -> Option<Vec<TransformFunction>> {
    let boxed = style.get_box();
    let mut functions = Vec::new();

    match &boxed.translate {
        GenericTranslate::None => {}
        GenericTranslate::Translate(x, y, z) => {
            if z.px() != 0.0 {
                return None;
            }
            functions.push(TransformFunction::Translate(
                x.resolve(Length::new(width)).px(),
                y.resolve(Length::new(height)).px(),
            ));
        }
    }
    match &boxed.rotate {
        GenericRotate::None => {}
        GenericRotate::Rotate(angle) => {
            functions.push(TransformFunction::Rotate(angle.radians()));
        }
        GenericRotate::Rotate3D(x, y, z, angle) => {
            if let Some(function) = axis_rotation(*x, *y, *z, angle.radians())? {
                functions.push(function);
            }
        }
    }
    match &boxed.scale {
        GenericScale::None => {}
        GenericScale::Scale(x, y, z) => {
            if *z != 1.0 {
                return None;
            }
            functions.push(TransformFunction::Scale(*x, *y));
        }
    }
    push_list(&mut functions, &boxed.transform.0, width, height)?;
    Some(functions)
}

/// `transform-origin` in CSS pixels from the box's top-left corner.
pub(crate) fn origin_of(style: &ComputedValues, width: f32, height: f32) -> (f32, f32) {
    let origin = &style.get_box().transform_origin;
    (
        origin.horizontal.resolve(Length::new(width)).px(),
        origin.vertical.resolve(Length::new(height)).px(),
    )
}

/// The box's transform as one 4x4 matrix about `transform-origin`, for a transform that
/// [`functions_of`] found to be 3D.
fn three_d(style: &ComputedValues, width: f32, height: f32) -> Transform3D {
    let boxed = style.get_box();
    let properties = property_functions_3d(style, width, height);
    let list = list_functions_3d(&boxed.transform.0, width, height);
    // The individual properties and the list are multiplied out apart and then together,
    // the order the matrix has always been worked out in.
    let mut matrix = product_3d(&properties).times(&product_3d(&list));

    // The origin a renderer is given lies in the box's plane, so a depth in
    // `transform-origin` goes into the matrix: move the origin's depth to zero, apply the
    // matrix, move it back.
    let depth = origin_depth(style);
    let (outer, inner) = if depth != 0.0 {
        let outer = Matrix3D::translation(0.0, 0.0, depth);
        let inner = Matrix3D::translation(0.0, 0.0, -depth);
        matrix = outer.times(&matrix).times(&inner);
        (outer, inner)
    } else {
        (Matrix3D::IDENTITY, Matrix3D::IDENTITY)
    };
    let mut functions = properties;
    functions.extend(list);
    Transform3D {
        matrix,
        origin: origin_of(style, width, height),
        backface_hidden: backface_hidden(style),
        functions,
        outer,
        inner,
    }
}

/// How far in front of the box's plane its `transform-origin` lies, in CSS pixels.
pub(crate) fn origin_depth(style: &ComputedValues) -> f32 {
    style.get_box().transform_origin.depth.px()
}

/// Whether `backface-visibility` is `hidden`.
pub(crate) fn backface_hidden(style: &ComputedValues) -> bool {
    style.slow_clone_backface_visibility() == style::computed_values::backface_visibility::T::Hidden
}

/// The functions of a box's `translate`, `rotate`, `scale` and `transform`, in the order a
/// browser applies them, each in its 3D form. Unlike [`functions_of`], a 3D function whose
/// arguments leave it flat (`rotateX(0deg)`) is kept: an animation from it to
/// `rotateX(360deg)` is a turn about x, which it can only be told by the kinds lining up.
pub(crate) fn functions_3d(
    style: &ComputedValues,
    width: f32,
    height: f32,
) -> Vec<TransformFunction3D> {
    let mut functions = property_functions_3d(style, width, height);
    functions.extend(list_functions_3d(
        &style.get_box().transform.0,
        width,
        height,
    ));
    functions
}

/// The 3D forms of the individual `translate`, `rotate` and `scale` properties, in that
/// order.
fn property_functions_3d(
    style: &ComputedValues,
    width: f32,
    height: f32,
) -> Vec<TransformFunction3D> {
    let boxed = style.get_box();
    let mut functions = Vec::new();
    match &boxed.translate {
        GenericTranslate::None => {}
        GenericTranslate::Translate(x, y, z) => {
            functions.push(TransformFunction3D::Translate(
                x.resolve(Length::new(width)).px(),
                y.resolve(Length::new(height)).px(),
                z.px(),
            ));
        }
    }
    match &boxed.rotate {
        GenericRotate::None => {}
        GenericRotate::Rotate(angle) => {
            functions.push(TransformFunction3D::Rotate(0.0, 0.0, 1.0, angle.radians()));
        }
        GenericRotate::Rotate3D(x, y, z, angle) => {
            functions.push(TransformFunction3D::Rotate(*x, *y, *z, angle.radians()));
        }
    }
    match &boxed.scale {
        GenericScale::None => {}
        GenericScale::Scale(x, y, z) => {
            functions.push(TransformFunction3D::Scale(*x, *y, *z));
        }
    }
    functions
}

/// Turns a box's 2D or 3D transform into a 3D one, for a box whose motion of `transform`
/// passes through a 3D transform: a renderer plays that motion as a matrix on the box's
/// 3D transform, so the box needs one even where it rests flat or untransformed.
///
/// A flat transform is lifted with the functions `style` writes when its 2D form dropped
/// some (see [`dropped_flat_3d`]), so that `rotateX(0deg) translateX(10px)` is lifted as
/// a turn about x and a move, which line up with `rotateX(360deg) translateX(20px)`.
pub(crate) fn lifted(moved: Moved, style: &ComputedValues, width: f32, height: f32) -> Moved {
    let written = dropped_flat_3d(&moved, style, width, height);
    let (functions, origin) = match moved {
        Moved::ThreeD(transform) => return Moved::ThreeD(transform),
        Moved::Matrix(transform) => (
            transform
                .functions
                .iter()
                .map(TransformFunction3D::from_2d)
                .collect(),
            transform.origin,
        ),
        Moved::Translated(x, y) => (
            vec![TransformFunction3D::Translate(x, y, 0.0)],
            origin_of(style, width, height),
        ),
        Moved::Nothing => (Vec::new(), origin_of(style, width, height)),
    };
    Moved::ThreeD(Transform3D::new(
        written.unwrap_or(functions),
        origin,
        origin_depth(style),
        backface_hidden(style),
    ))
}

/// The functions `style` writes, each in its 3D form, when the flat transform `moved`
/// stands for has fewer of them: a 3D function whose arguments leave it flat
/// (`rotateX(0deg)`, `translateZ(0)`, `scaleZ(1)`) has no 2D form, so the 2D transform
/// leaves it out. A transition from such a transform to `rotateX(360deg)` turns a whole
/// turn about x, and only the full list says so: the matrices of the two ends are the
/// same. `None` when nothing was left out, and for a 3D transform, which keeps every
/// function itself.
pub(crate) fn dropped_flat_3d(
    moved: &Moved,
    style: &ComputedValues,
    width: f32,
    height: f32,
) -> Option<Vec<TransformFunction3D>> {
    let kept = match moved {
        Moved::ThreeD(_) => return None,
        Moved::Matrix(transform) => transform.functions.len(),
        Moved::Translated(..) => 1,
        Moved::Nothing => 0,
    };
    let written = functions_3d(style, width, height);
    (written.len() != kept).then_some(written)
}

/// A parent's `perspective` as its children see it: the viewer's distance from the plane,
/// and the point the viewer looks at (`perspective-origin`) in document coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Perspective {
    pub(crate) depth: f32,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

/// The `perspective` that `style` gives the children of a box whose border box is at
/// (`x`, `y`) and is `width` by `height`. `None` for `perspective: none`.
///
/// `perspective-origin` is measured from the top-left corner of the box's reference box,
/// which for an element laid out by CSS is its border box, and its percentages are of that
/// box's size.
pub(crate) fn perspective_of(
    style: &ComputedValues,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> Option<Perspective> {
    let boxed = style.get_box();
    let depth = match &boxed.perspective {
        style::values::computed::Perspective::None => return None,
        style::values::computed::Perspective::Length(depth) => depth.0.px(),
    };
    let origin = &boxed.perspective_origin;
    Some(Perspective {
        depth,
        x: x + origin.horizontal.resolve(Length::new(width)).px(),
        y: y + origin.vertical.resolve(Length::new(height)).px(),
    })
}

/// Puts the parent's `perspective` in front of a child's 3D transform, for the child whose
/// untransformed border box has its top-left corner at (`x`, `y`) in the document.
///
/// CSS draws the child with `T(p) P T(-p)` applied after its own transform, where `P` is
/// the matrix of `perspective(depth)` and `p` is the perspective origin: move the origin
/// to zero, divide by the distance, move it back. The child's own transform is
/// `T(o) M T(-o)` about its `transform-origin` `o`. With both points measured from the
/// child's corner, what is drawn is
///
/// ```text
/// T(p) P T(-p) T(o) M T(-o)  =  T(o) [T(p - o) P T(o - p) M] T(-o)
/// ```
///
/// so the matrix in the brackets, about the same `transform-origin`, is the one transform
/// the renderer needs. Nothing about the parent travels beside it.
pub(crate) fn under_perspective(
    transform: Transform3D,
    perspective: &Perspective,
    x: f32,
    y: f32,
) -> Transform3D {
    let across = perspective.x - x - transform.origin.0;
    let down = perspective.y - y - transform.origin.1;
    let front = Matrix3D::translation(across, down, 0.0)
        .times(&Matrix3D::perspective(perspective.depth))
        .times(&Matrix3D::translation(-across, -down, 0.0));
    Transform3D {
        matrix: front.times(&transform.matrix),
        outer: front.times(&transform.outer),
        ..transform
    }
}

/// The product of a `transform` list as a 4x4 matrix, in list order.
fn list_matrix_3d(ops: &[TransformOperation], width: f32, height: f32) -> Matrix3D {
    product_3d(&list_functions_3d(ops, width, height))
}

/// The functions of a `transform` list in their 3D forms, in list order. A step of an
/// interpolation or accumulation stylo left in the list is the matrix it comes to.
fn list_functions_3d(
    ops: &[TransformOperation],
    width: f32,
    height: f32,
) -> Vec<TransformFunction3D> {
    let across =
        |value: &style::values::computed::LengthPercentage| value.resolve(Length::new(width)).px();
    let down =
        |value: &style::values::computed::LengthPercentage| value.resolve(Length::new(height)).px();
    let flat = |matrix: Matrix2D| TransformFunction3D::Matrix(Matrix3D::from_2d(&matrix));
    ops.iter()
        .map(|op| match op {
            Operation::Matrix(m) => flat(Matrix2D {
                a: m.a,
                b: m.b,
                c: m.c,
                d: m.d,
                e: m.e,
                f: m.f,
            }),
            Operation::Matrix3D(m) => TransformFunction3D::Matrix(Matrix3D([
                m.m11, m.m12, m.m13, m.m14, m.m21, m.m22, m.m23, m.m24, m.m31, m.m32, m.m33, m.m34,
                m.m41, m.m42, m.m43, m.m44,
            ])),
            Operation::Skew(x, y) => TransformFunction3D::Skew(x.radians(), y.radians()),
            Operation::SkewX(x) => TransformFunction3D::Skew(x.radians(), 0.0),
            Operation::SkewY(y) => TransformFunction3D::Skew(0.0, y.radians()),
            Operation::Translate(x, y) => TransformFunction3D::Translate(across(x), down(y), 0.0),
            Operation::TranslateX(x) => TransformFunction3D::Translate(across(x), 0.0, 0.0),
            Operation::TranslateY(y) => TransformFunction3D::Translate(0.0, down(y), 0.0),
            Operation::TranslateZ(z) => TransformFunction3D::Translate(0.0, 0.0, z.px()),
            Operation::Translate3D(x, y, z) => {
                TransformFunction3D::Translate(across(x), down(y), z.px())
            }
            Operation::Scale(x, y) => TransformFunction3D::Scale(*x, *y, 1.0),
            Operation::ScaleX(x) => TransformFunction3D::Scale(*x, 1.0, 1.0),
            Operation::ScaleY(y) => TransformFunction3D::Scale(1.0, *y, 1.0),
            Operation::ScaleZ(z) => TransformFunction3D::Scale(1.0, 1.0, *z),
            Operation::Scale3D(x, y, z) => TransformFunction3D::Scale(*x, *y, *z),
            Operation::Rotate(angle) | Operation::RotateZ(angle) => {
                TransformFunction3D::Rotate(0.0, 0.0, 1.0, angle.radians())
            }
            Operation::RotateX(angle) => {
                TransformFunction3D::Rotate(1.0, 0.0, 0.0, angle.radians())
            }
            Operation::RotateY(angle) => {
                TransformFunction3D::Rotate(0.0, 1.0, 0.0, angle.radians())
            }
            Operation::Rotate3D(x, y, z, angle) => {
                TransformFunction3D::Rotate(*x, *y, *z, angle.radians())
            }
            Operation::Perspective(depth) => {
                TransformFunction3D::Perspective(depth.infinity_or(|length| length.px()))
            }
            Operation::InterpolateMatrix {
                from_list,
                to_list,
                progress,
            } => {
                let from = list_matrix_3d(&from_list.0, width, height);
                let to = list_matrix_3d(&to_list.0, width, height);
                TransformFunction3D::Matrix(interpolate_3d(&from, &to, progress.0))
            }
            Operation::AccumulateMatrix {
                from_list,
                to_list,
                count,
            } => {
                let from = list_matrix_3d(&from_list.0, width, height);
                let to = list_matrix_3d(&to_list.0, width, height);
                TransformFunction3D::Matrix(accumulate_3d(&from, &to, *count))
            }
        })
        .collect()
}

/// `rotate3d(x, y, z, angle)`: flat only when the axis is the z axis, or the angle is
/// nothing so that nothing turns. The outer `None` is "3D"; the inner one is "no function
/// needed".
fn axis_rotation(x: f32, y: f32, z: f32, radians: f32) -> Option<Option<TransformFunction>> {
    if radians == 0.0 {
        return Some(None);
    }
    if x == 0.0 && y == 0.0 && z != 0.0 {
        return Some(Some(TransformFunction::Rotate(radians * z.signum())));
    }
    None
}

/// Appends the functions of a `transform` list. `None` when one of them is 3D.
fn push_list(
    out: &mut Vec<TransformFunction>,
    ops: &[TransformOperation],
    width: f32,
    height: f32,
) -> Option<()> {
    let across =
        |value: &style::values::computed::LengthPercentage| value.resolve(Length::new(width)).px();
    let down =
        |value: &style::values::computed::LengthPercentage| value.resolve(Length::new(height)).px();
    for op in ops {
        let function = match op {
            Operation::Matrix(m) => Some(TransformFunction::Matrix(Matrix2D {
                a: m.a,
                b: m.b,
                c: m.c,
                d: m.d,
                e: m.e,
                f: m.f,
            })),
            Operation::Matrix3D(m) => {
                let flat = (*m).into_2d().ok()?;
                Some(TransformFunction::Matrix(Matrix2D {
                    a: flat.a,
                    b: flat.b,
                    c: flat.c,
                    d: flat.d,
                    e: flat.e,
                    f: flat.f,
                }))
            }
            Operation::Skew(x, y) => Some(TransformFunction::Skew(x.radians(), y.radians())),
            Operation::SkewX(x) => Some(TransformFunction::Skew(x.radians(), 0.0)),
            Operation::SkewY(y) => Some(TransformFunction::Skew(0.0, y.radians())),
            Operation::Translate(x, y) => Some(TransformFunction::Translate(across(x), down(y))),
            Operation::TranslateX(x) => Some(TransformFunction::Translate(across(x), 0.0)),
            Operation::TranslateY(y) => Some(TransformFunction::Translate(0.0, down(y))),
            Operation::TranslateZ(z) => {
                if z.px() != 0.0 {
                    return None;
                }
                None
            }
            Operation::Translate3D(x, y, z) => {
                if z.px() != 0.0 {
                    return None;
                }
                Some(TransformFunction::Translate(across(x), down(y)))
            }
            Operation::Scale(x, y) => Some(TransformFunction::Scale(*x, *y)),
            Operation::ScaleX(x) => Some(TransformFunction::Scale(*x, 1.0)),
            Operation::ScaleY(y) => Some(TransformFunction::Scale(1.0, *y)),
            Operation::ScaleZ(z) => {
                if *z != 1.0 {
                    return None;
                }
                None
            }
            Operation::Scale3D(x, y, z) => {
                if *z != 1.0 {
                    return None;
                }
                Some(TransformFunction::Scale(*x, *y))
            }
            Operation::Rotate(angle) | Operation::RotateZ(angle) => {
                Some(TransformFunction::Rotate(angle.radians()))
            }
            Operation::RotateX(angle) | Operation::RotateY(angle) => {
                if angle.radians() != 0.0 {
                    return None;
                }
                None
            }
            Operation::Rotate3D(x, y, z, angle) => axis_rotation(*x, *y, *z, angle.radians())?,
            Operation::Perspective(_) => return None,
            Operation::InterpolateMatrix {
                from_list,
                to_list,
                progress,
            } => {
                let from = list_matrix(&from_list.0, width, height)?;
                let to = list_matrix(&to_list.0, width, height)?;
                Some(TransformFunction::Matrix(interpolate_2d(
                    &from, &to, progress.0,
                )))
            }
            Operation::AccumulateMatrix {
                from_list,
                to_list,
                count,
            } => {
                let from = list_matrix(&from_list.0, width, height)?;
                let to = list_matrix(&to_list.0, width, height)?;
                Some(TransformFunction::Matrix(accumulate_2d(&from, &to, *count)))
            }
        };
        out.extend(function);
    }
    Some(())
}

fn list_matrix(ops: &[TransformOperation], width: f32, height: f32) -> Option<Matrix2D> {
    let mut functions = Vec::new();
    push_list(&mut functions, ops, width, height)?;
    Some(
        functions
            .iter()
            .fold(Matrix2D::IDENTITY, |total, function| {
                total.times(&function.matrix())
            }),
    )
}

/// `from` and `to` blended by the style engine, which takes both apart into translation,
/// rotation, skew, scale and perspective the way CSS Transforms does. `None` when one of
/// them cannot be taken apart, as a scale by zero cannot.
fn blend(from: &Matrix3D, to: &Matrix3D, procedure: Procedure) -> Option<Matrix3D> {
    let blended = style_matrix(from)
        .animate(&style_matrix(to), procedure)
        .ok()?;
    Some(Matrix3D([
        blended.m11,
        blended.m12,
        blended.m13,
        blended.m14,
        blended.m21,
        blended.m22,
        blended.m23,
        blended.m24,
        blended.m31,
        blended.m32,
        blended.m33,
        blended.m34,
        blended.m41,
        blended.m42,
        blended.m43,
        blended.m44,
    ]))
}

fn style_matrix(matrix: &Matrix3D) -> StyleMatrix3D {
    let [
        m11,
        m12,
        m13,
        m14,
        m21,
        m22,
        m23,
        m24,
        m31,
        m32,
        m33,
        m34,
        m41,
        m42,
        m43,
        m44,
    ] = matrix.0;
    StyleMatrix3D {
        m11,
        m12,
        m13,
        m14,
        m21,
        m22,
        m23,
        m24,
        m31,
        m32,
        m33,
        m34,
        m41,
        m42,
        m43,
        m44,
    }
}

/// The matrix `progress` of the way from `from` to `to`; the nearer one when they cannot be
/// blended.
pub(crate) fn interpolate_3d(from: &Matrix3D, to: &Matrix3D, progress: f32) -> Matrix3D {
    let procedure = Procedure::Interpolate {
        progress: f64::from(progress),
    };
    blend(from, to, procedure).unwrap_or(if progress < 0.5 { *from } else { *to })
}

/// `count` times `from`, and `to` on top; `to` alone when they cannot be blended.
fn accumulate_3d(from: &Matrix3D, to: &Matrix3D, count: i32) -> Matrix3D {
    let procedure = Procedure::Accumulate {
        count: u64::try_from(count).unwrap_or(0),
    };
    blend(from, to, procedure).unwrap_or(*to)
}

fn interpolate_2d(from: &Matrix2D, to: &Matrix2D, progress: f32) -> Matrix2D {
    flat(&interpolate_3d(
        &Matrix3D::from_2d(from),
        &Matrix3D::from_2d(to),
        progress,
    ))
}

fn accumulate_2d(from: &Matrix2D, to: &Matrix2D, count: i32) -> Matrix2D {
    flat(&accumulate_3d(
        &Matrix3D::from_2d(from),
        &Matrix3D::from_2d(to),
        count,
    ))
}

/// The 2D part of a matrix blended from two flat ones, which is flat too.
fn flat(matrix: &Matrix3D) -> Matrix2D {
    let [a, b, _, _, c, d, _, _, _, _, _, _, e, f, _, _] = matrix.0;
    Matrix2D { a, b, c, d, e, f }
}

#[cfg(test)]
mod tests {
    use style::values::computed::angle::Angle;
    use style::values::computed::{LengthPercentage, Percentage};
    use style::values::generics::transform::Transform as GenericTransform;

    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn assert_matrix_2d_close(actual: Matrix2D, expected: Matrix2D) {
        assert!(
            close(actual.a, expected.a)
                && close(actual.b, expected.b)
                && close(actual.c, expected.c)
                && close(actual.d, expected.d)
                && close(actual.e, expected.e)
                && close(actual.f, expected.f),
            "actual {actual:?} != expected {expected:?}"
        );
    }

    fn assert_matrix_3d_close(actual: Matrix3D, expected: Matrix3D) {
        for (index, (&a, &e)) in actual.0.iter().zip(expected.0.iter()).enumerate() {
            assert!(
                close(a, e),
                "entry {index}: actual {a} != expected {e}\nactual:   {actual:?}\nexpected: {expected:?}"
            );
        }
    }

    #[test]
    fn fr34_1_interpolate_matrix_2d_rotates_without_shrinking() {
        let from = GenericTransform(vec![Operation::Rotate(Angle::from_degrees(0.0))].into());
        let to = GenericTransform(vec![Operation::Rotate(Angle::from_degrees(90.0))].into());
        let op = Operation::InterpolateMatrix {
            from_list: from,
            to_list: to,
            progress: Percentage(0.5),
        };
        let matrix = list_matrix(&[op], 100.0, 100.0).expect("2D matrix");
        let expected = Matrix2D::rotation(45.0f32.to_radians());
        assert_matrix_2d_close(matrix, expected);
        assert!(
            close(matrix.determinant(), 1.0),
            "decomposed rotation preserves area: det={}",
            matrix.determinant()
        );
    }

    #[test]
    fn fr34_1_accumulate_matrix_2d_combines_translation_scale_and_rotation() {
        let from = GenericTransform(
            vec![
                Operation::TranslateX(LengthPercentage::new_length(Length::new(10.0))),
                Operation::Rotate(Angle::from_degrees(30.0)),
                Operation::Scale(2.0, 1.5),
            ]
            .into(),
        );
        let to = GenericTransform(
            vec![
                Operation::TranslateX(LengthPercentage::new_length(Length::new(5.0))),
                Operation::Rotate(Angle::from_degrees(15.0)),
                Operation::Scale(1.25, 2.0),
            ]
            .into(),
        );
        let op = Operation::AccumulateMatrix {
            from_list: from,
            to_list: to,
            count: 2,
        };
        let matrix = list_matrix(&[op], 100.0, 100.0).expect("2D matrix");
        // translate: 10*2 + 5 = 25; rotate: 30*2 + 15 = 75deg; scale: (2-1)*2+1.25=3.25, (1.5-1)*2+2=3.0
        let expected = Matrix2D::translation(25.0, 0.0)
            .times(&Matrix2D::rotation(75.0f32.to_radians()))
            .times(&Matrix2D::scaling(3.25, 3.0));
        assert_matrix_2d_close(matrix, expected);
    }

    #[test]
    fn fr34_1_interpolate_matrix_3d_slerps_rotation_and_interpolates_perspective() {
        let from = Matrix3D::perspective(400.0).times(&Matrix3D::rotation(0.0, 1.0, 0.0, 0.0));
        let to = Matrix3D::perspective(200.0).times(&Matrix3D::rotation(
            0.0,
            1.0,
            0.0,
            90.0f32.to_radians(),
        ));
        let mid = interpolate_3d(&from, &to, 0.5);
        // Perspective -1/d interpolates linearly from -1/400 to -1/200 (-0.00375),
        // and rotation slerps to rotateY(45deg).
        let mut expected = Matrix3D::IDENTITY;
        expected.0[11] = (-1.0 / 400.0 + -1.0 / 200.0) * 0.5;
        expected = expected.times(&Matrix3D::rotation(0.0, 1.0, 0.0, 45.0f32.to_radians()));
        assert_matrix_3d_close(mid, expected);
    }

    #[test]
    fn fr34_1_accumulate_matrix_3d_combines_translation_scale_and_rotation() {
        let from = GenericTransform(
            vec![
                Operation::Translate3D(
                    LengthPercentage::new_length(Length::new(10.0)),
                    LengthPercentage::new_length(Length::new(0.0)),
                    Length::new(20.0),
                ),
                Operation::RotateY(Angle::from_degrees(30.0)),
                Operation::Scale3D(1.5, 1.0, 2.0),
            ]
            .into(),
        );
        let to = GenericTransform(
            vec![
                Operation::Translate3D(
                    LengthPercentage::new_length(Length::new(5.0)),
                    LengthPercentage::new_length(Length::new(4.0)),
                    Length::new(10.0),
                ),
                Operation::RotateY(Angle::from_degrees(15.0)),
                Operation::Scale3D(1.0, 1.5, 1.0),
            ]
            .into(),
        );
        let op = Operation::AccumulateMatrix {
            from_list: from,
            to_list: to,
            count: 2,
        };
        let matrix = list_matrix_3d(&[op], 100.0, 100.0);
        // translate: (25, 4, 50); rotateY: 75deg; scale: (2.0, 1.5, 3.0)
        let expected = Matrix3D::translation(25.0, 4.0, 50.0)
            .times(&Matrix3D::rotation(0.0, 1.0, 0.0, 75.0f32.to_radians()))
            .times(&Matrix3D::scaling(2.0, 1.5, 3.0));
        assert_matrix_3d_close(matrix, expected);
    }

    /// A skewed box halfway to an unskewed one has half the skew.
    #[test]
    fn fr34_1_interpolate_matrix_2d_blends_a_skew() {
        let from = Matrix2D::skew(0.0, 0.0);
        let to = Matrix2D::skew(45.0f32.to_radians(), 0.0);
        let mid = interpolate_2d(&from, &to, 0.5);
        let expected = Matrix2D {
            c: 0.5,
            ..Matrix2D::IDENTITY
        };
        assert_matrix_2d_close(mid, expected);
    }

    #[test]
    fn fr34_1_singular_matrix_interpolation_falls_back_to_discrete_step() {
        let singular = Matrix2D::scaling(0.0, 1.0);
        let target = Matrix2D::translation(20.0, 10.0);
        assert_matrix_2d_close(interpolate_2d(&singular, &target, 0.25), singular);
        assert_matrix_2d_close(interpolate_2d(&singular, &target, 0.75), target);
        assert_matrix_2d_close(accumulate_2d(&singular, &target, 2), target);

        let singular_3d = Matrix3D::scaling(0.0, 1.0, 1.0);
        let target_3d = Matrix3D::translation(20.0, 10.0, 5.0);
        assert_matrix_3d_close(interpolate_3d(&singular_3d, &target_3d, 0.25), singular_3d);
        assert_matrix_3d_close(interpolate_3d(&singular_3d, &target_3d, 0.75), target_3d);
        assert_matrix_3d_close(accumulate_3d(&singular_3d, &target_3d, 2), target_3d);
    }
}
