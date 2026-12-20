// SPDX-License-Identifier: GPL-3.0-only
use super::{FieldContent, ModifierElement, Node, NodeKind};
use crate::rebuilt::BuiltLike;

impl Node {
    pub(crate) fn is_built_like(
        &self,
        tree: &[Node],
        earlier: &Self,
        earlier_tree: &[Node],
    ) -> bool {
        let Self {
            id,
            kind,
            children,
            modifier,
            gap,
            align,
            layout_direction,
            flow,
            invalid_weight,
            visual_scale,
            scroll,
            gestures: _gestures_are_handlers,
            hover_action: _hover_action_is_a_handler,
            hover_effects,
            key_action: _key_action_is_a_handler,
            typed_text_action: _typed_text_action_is_a_handler,
            measured,
            content_sizes,
            modal,
            focusable,
            focus_within,
            tag,
            window_region,
            references,
            tooltip,
            cursor,
            interaction,
            state_styles,
            interaction_observer,
            user_select,
            scroll_action: _scroll_action_is_a_handler,
            enabled,
            input_propagation: _input_propagation_is_read_while_routing,
            selected,
            transition,
            identity,
            semantics,
            semantics_provider,
            accessibility_actions: _accessibility_actions_are_handlers,
            component,
            on_exit: _on_exit_is_a_handler,
            crossings,
        } = self;
        let child_ids = (children.iter()).map(|child| tree[*child].id);
        let earlier_child_ids = (earlier.children.iter()).map(|child| earlier_tree[*child].id);
        *id == earlier.id
            && kind.is_built_like(&earlier.kind)
            && child_ids.eq(earlier_child_ids)
            && modifier.is_built_like(&earlier.modifier)
            && *gap == earlier.gap
            && *align == earlier.align
            && *layout_direction == earlier.layout_direction
            && *flow == earlier.flow
            && *invalid_weight == earlier.invalid_weight
            && *visual_scale == earlier.visual_scale
            && scroll.is_built_like(&earlier.scroll)
            && self.handles_input() == earlier.handles_input()
            && self.follows_hover() == earlier.follows_hover()
            && hover_effects.is_built_like(&earlier.hover_effects)
            && measured.is_built_like(&earlier.measured)
            && content_sizes.is_built_like(&earlier.content_sizes)
            && *modal == earlier.modal
            && *focusable == earlier.focusable
            && *focus_within == earlier.focus_within
            && *tag == earlier.tag
            && *window_region == earlier.window_region
            && *references == earlier.references
            && *tooltip == earlier.tooltip
            && *cursor == earlier.cursor
            && *interaction == earlier.interaction
            && *state_styles == earlier.state_styles
            && interaction_observer.is_built_like(&earlier.interaction_observer)
            && *user_select == earlier.user_select
            && *enabled == earlier.enabled
            && *selected == earlier.selected
            && *transition == earlier.transition
            && *identity == earlier.identity
            && *semantics == earlier.semantics
            && semantics_provider.is_built_like(&earlier.semantics_provider)
            && component.is_some() == earlier.component.is_some()
            && crossings.is_built_like(&earlier.crossings)
    }
}

impl BuiltLike for NodeKind {
    fn is_built_like(&self, earlier: &Self) -> bool {
        match self {
            Self::Container(arrangement) => {
                matches!(earlier, Self::Container(earlier) if arrangement == earlier)
            }
            Self::Text(text, style) => {
                matches!(earlier, Self::Text(earlier_text, earlier_style)
                    if text == earlier_text && style == earlier_style)
            }
            Self::Spacer(size) => matches!(earlier, Self::Spacer(earlier) if size == earlier),
            Self::Canvas {
                size,
                draw,
                draw_context,
            } => matches!(earlier, Self::Canvas {
                    size: earlier_size,
                    draw: earlier_draw,
                    draw_context: earlier_context,
                } if size == earlier_size && draw.is_built_like(earlier_draw) && draw_context == earlier_context),
            Self::Icon {
                icon,
                color,
                style,
                size,
            } => matches!(earlier, Self::Icon {
                    icon: earlier_icon,
                    color: earlier_color,
                    style: earlier_style,
                    size: earlier_size,
                } if icon == earlier_icon && color == earlier_color && style == earlier_style && size == earlier_size),
            Self::Image {
                image,
                size,
                fit,
                viewport,
            } => matches!(earlier, Self::Image {
                    image: earlier_image,
                    size: earlier_size,
                    fit: earlier_fit,
                    viewport: earlier_viewport,
                } if image == earlier_image && size == earlier_size && fit == earlier_fit && viewport == earlier_viewport),
            Self::Graft {
                namespace, size, ..
            } => matches!(earlier, Self::Graft {
                    namespace: earlier_namespace,
                    size: earlier_size,
                    ..
                } if namespace == earlier_namespace && size == earlier_size),
            Self::TextInput {
                content,
                placeholder,
                style,
                hints,
            } => matches!(earlier, Self::TextInput {
                    content: earlier_content,
                    placeholder: earlier_placeholder,
                    style: earlier_style,
                    hints: earlier_hints,
                } if content.is_built_like(earlier_content)
                    && placeholder == earlier_placeholder
                    && style == earlier_style
                    && hints == earlier_hints),
        }
    }
}

impl BuiltLike for FieldContent {
    fn is_built_like(&self, earlier: &Self) -> bool {
        match self {
            Self::Plain {
                value,
                change,
                lines,
            } => matches!(earlier, Self::Plain {
                    value: earlier_value,
                    change: earlier_change,
                    lines: earlier_lines,
                } if value == earlier_value && change.is_built_like(earlier_change) && lines == earlier_lines),
            Self::Protected(input) => {
                matches!(earlier, Self::Protected(earlier) if input.is_built_like(earlier))
            }
        }
    }
}

impl BuiltLike for ModifierElement {
    fn is_built_like(&self, earlier: &Self) -> bool {
        match self {
            Self::Padding(insets) => matches!(earlier, Self::Padding(earlier) if insets == earlier),
            Self::Width(width) => {
                matches!(earlier, Self::Width(earlier) if width.is_built_like(earlier))
            }
            Self::Height(height) => {
                matches!(earlier, Self::Height(earlier) if height.is_built_like(earlier))
            }
            Self::MinSize(size) => matches!(earlier, Self::MinSize(earlier) if size == earlier),
            Self::MaxSize(size) => matches!(earlier, Self::MaxSize(earlier) if size == earlier),
            Self::MeasurementLimit(size) => {
                matches!(earlier, Self::MeasurementLimit(earlier) if size == earlier)
            }
            Self::FillWidth => matches!(earlier, Self::FillWidth),
            Self::FillHeight => matches!(earlier, Self::FillHeight),
            Self::Background(brush) => {
                matches!(earlier, Self::Background(earlier) if brush == earlier)
            }
            Self::ShaderFill { fill, corners } => matches!(earlier,
                Self::ShaderFill { fill: earlier_fill, corners: earlier_corners }
                    if fill == earlier_fill && corners == earlier_corners),
            Self::Border { stroke, corners } => matches!(earlier,
                Self::Border { stroke: earlier_stroke, corners: earlier_corners }
                    if stroke == earlier_stroke && corners == earlier_corners),
            Self::Clip(corners) => matches!(earlier, Self::Clip(earlier) if corners == earlier),
            Self::ClipRect(rect, corners) => matches!(earlier,
                Self::ClipRect(earlier_rect, earlier_corners) if rect == earlier_rect && corners == earlier_corners),
            Self::Effect { blur, filter } => matches!(earlier,
                Self::Effect { blur: earlier_blur, filter: earlier_filter }
                    if blur == earlier_blur && filter == earlier_filter),
            Self::Backdrop { effect, corners } => matches!(earlier,
                Self::Backdrop { effect: earlier_effect, corners: earlier_corners }
                    if effect == earlier_effect && corners == earlier_corners),
            Self::Shadow { shadow, corners } => matches!(earlier,
                Self::Shadow { shadow: earlier_shadow, corners: earlier_corners }
                    if shadow == earlier_shadow && corners == earlier_corners),
            Self::Outline {
                stroke,
                corners,
                offset,
            } => matches!(earlier,
                Self::Outline { stroke: earlier_stroke, corners: earlier_corners, offset: earlier_offset }
                    if stroke == earlier_stroke && corners == earlier_corners && offset == earlier_offset),
            Self::Material(material) => {
                matches!(earlier, Self::Material(earlier) if material == earlier)
            }
            Self::MaterialGroup { material, spacing } => matches!(earlier,
                Self::MaterialGroup { material: earlier_material, spacing: earlier_spacing }
                    if material == earlier_material && spacing == earlier_spacing),
            Self::Island(corners) => matches!(earlier, Self::Island(earlier) if corners == earlier),
            Self::Opacity(opacity) => {
                matches!(earlier, Self::Opacity(earlier) if opacity == earlier)
            }
            Self::Rotation(angle) => {
                matches!(earlier, Self::Rotation(earlier) if angle == earlier)
            }
            Self::Offset(offset) => {
                matches!(earlier, Self::Offset(earlier) if offset.is_built_like(earlier))
            }
            Self::Position(position) => {
                matches!(earlier, Self::Position(earlier) if position.is_built_like(earlier))
            }
            Self::ShownWhen(shown) => {
                matches!(earlier, Self::ShownWhen(earlier) if shown.is_built_like(earlier))
            }
            Self::AnimatedOffset(offset) => {
                matches!(earlier, Self::AnimatedOffset(earlier) if offset.is_built_like(earlier))
            }
            Self::AnimatedOpacity(opacity) => {
                matches!(earlier, Self::AnimatedOpacity(earlier) if opacity.is_built_like(earlier))
            }
            Self::AnimatedRotation(angle) => {
                matches!(earlier, Self::AnimatedRotation(earlier) if angle.is_built_like(earlier))
            }
            Self::AnimatedShrink(factor) => {
                matches!(earlier, Self::AnimatedShrink(earlier) if factor.is_built_like(earlier))
            }
            Self::AnimatedBackground(color) => {
                matches!(earlier, Self::AnimatedBackground(earlier) if color.is_built_like(earlier))
            }
            Self::FollowScroll { scroll, travel } => matches!(earlier,
                Self::FollowScroll { scroll: earlier_scroll, travel: earlier_travel }
                    if scroll.is_built_like(earlier_scroll) && travel == earlier_travel),
            Self::Invalid { value, cause } => matches!(earlier,
                Self::Invalid { value: earlier_value, cause: earlier_cause }
                    if value == earlier_value && cause == earlier_cause),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::Animation;
    use crate::test_error::TestResult;
    use crate::units::{FiniteRadians, Radians, RadiansExt};

    #[test]
    fn rotation_modifiers_compare_by_angle_or_animation_identity() -> TestResult {
        let quarter = ModifierElement::Rotation(FiniteRadians::try_new(90.deg())?);
        let same_quarter = ModifierElement::Rotation(FiniteRadians::try_new(90.deg())?);
        let half = ModifierElement::Rotation(FiniteRadians::try_new(180.deg())?);
        assert!(quarter.is_built_like(&same_quarter));
        assert!(!quarter.is_built_like(&half));

        let first = Animation::new(Radians::ZERO)?;
        let second = Animation::new(Radians::ZERO)?;
        let animated_first = ModifierElement::AnimatedRotation(first.clone());
        let animated_same = ModifierElement::AnimatedRotation(first);
        let animated_second = ModifierElement::AnimatedRotation(second);
        assert!(animated_first.is_built_like(&animated_same));
        assert!(!animated_first.is_built_like(&animated_second));
        assert!(!quarter.is_built_like(&animated_first));
        Ok(())
    }
}
