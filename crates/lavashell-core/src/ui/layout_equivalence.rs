// SPDX-License-Identifier: GPL-3.0-only
use super::{FieldContent, IconSize, ModifierElement, Node, NodeKind, Scroller};
use crate::reactive::Phase;
use crate::rebuilt::BuiltLike;
use crate::scene::TextStyle;
use crate::units::Dp;
use lavashell_enum_values::FlagSet;

impl Node {
    pub(crate) fn has_same_layout(&self, earlier: &Self, is_root: bool) -> bool {
        let Self {
            id,
            kind,
            children: _children_compared_by_subtree_walk,
            modifier,
            gap,
            align,
            layout_direction,
            flow,
            invalid_weight,
            visual_scale,
            scroll,
            gestures: _gestures_are_read_during_input_and_paint,
            hover_action: _hover_action_is_read_during_input,
            hover_effects: _hover_effects_are_read_during_paint,
            key_action: _key_action_is_read_during_input,
            typed_text_action: _typed_text_action_is_read_during_input,
            measured,
            content_sizes,
            modal,
            focusable,
            focus_within: _focus_within_is_read_during_paint,
            tag: _tag_is_not_read_during_layout,
            window_region,
            references,
            tooltip: _tooltip_is_read_during_paint_and_input,
            cursor: _cursor_is_read_during_input,
            interaction: _interaction_is_read_during_paint,
            state_styles: _state_styles_are_read_during_paint,
            interaction_observer: _interaction_observer_is_read_during_input,
            user_select: _user_select_is_read_during_paint_and_input,
            scroll_action: _scroll_action_is_read_during_input,
            enabled,
            input_propagation: _input_propagation_is_read_during_input,
            selected: _selected_is_read_during_accessibility_and_paint,
            transition: _transition_is_read_during_paint,
            identity,
            semantics: _semantics_are_read_during_accessibility,
            semantics_provider: _semantics_provider_is_read_during_accessibility,
            accessibility_actions: _accessibility_actions_are_read_during_input,
            component,
            on_exit: _on_exit_is_read_on_node_departure,
            crossings: _crossings_are_read_during_paint,
        } = self;
        *id == earlier.id
            && kind.has_same_layout(&earlier.kind)
            && modifier.len() == earlier.modifier.len()
            && (modifier.iter().zip(&earlier.modifier))
                .all(|(current, earlier)| current.has_same_layout(earlier))
            && *gap == earlier.gap
            && *align == earlier.align
            && *layout_direction == earlier.layout_direction
            && *flow == earlier.flow
            && invalid_weight.is_none()
            && *invalid_weight == earlier.invalid_weight
            && *visual_scale == earlier.visual_scale
            && scroller_has_same_layout(scroll.as_ref(), earlier.scroll.as_ref())
            && measured.is_built_like(&earlier.measured)
            && content_sizes.is_built_like(&earlier.content_sizes)
            && *modal == earlier.modal
            && *focusable == earlier.focusable
            && *window_region == earlier.window_region
            && *references == earlier.references
            && *enabled == earlier.enabled
            && *identity == earlier.identity
            && component.is_some() == earlier.component.is_some()
            && (is_root
                || (earlier.component.as_ref()).is_none_or(|earlier_component| {
                    !earlier_component.scope.has_read(Phase::Layout)
                        && !earlier_component.scope.dirty().contains(Phase::Layout)
                }))
    }
}

fn scroller_has_same_layout(current: Option<&Scroller>, earlier: Option<&Scroller>) -> bool {
    match (current, earlier) {
        (Some(current), Some(earlier)) => {
            current.scrolling.is_built_like(&earlier.scrolling)
                && text_style_has_same_layout(&current.line, &earlier.line)
        }
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

fn text_style_has_same_layout(current: &TextStyle<Dp>, earlier: &TextStyle<Dp>) -> bool {
    let TextStyle {
        size,
        color: _color_is_read_during_paint,
        family,
        features,
        weight,
        max_lines,
        letter_spacing,
        line_height,
        alignment,
        layout_direction,
        spans,
        colored_ranges: _colored_ranges_are_read_during_paint,
    } = current;
    *size == earlier.size
        && *family == earlier.family
        && *features == earlier.features
        && *weight == earlier.weight
        && *max_lines == earlier.max_lines
        && *letter_spacing == earlier.letter_spacing
        && *line_height == earlier.line_height
        && *alignment == earlier.alignment
        && *layout_direction == earlier.layout_direction
        && *spans == earlier.spans
}

impl NodeKind {
    fn has_same_layout(&self, earlier: &Self) -> bool {
        match self {
            Self::Container(arrangement) => {
                matches!(earlier, Self::Container(earlier) if arrangement == earlier)
            }
            Self::Text(text, style) => matches!(earlier,
                Self::Text(earlier_text, earlier_style)
                    if text == earlier_text && text_style_has_same_layout(style, earlier_style)),
            Self::Spacer(size) => matches!(earlier, Self::Spacer(earlier) if size == earlier),
            Self::Canvas { size, .. } => matches!(earlier,
                Self::Canvas { size: earlier_size, .. } if size == earlier_size),
            Self::Icon { size, .. } => matches!(earlier,
                Self::Icon { size: earlier_size, .. } if size.has_same_layout(earlier_size)),
            Self::Image { size, .. } => matches!(earlier,
                Self::Image { size: earlier_size, .. } if size == earlier_size),
            Self::Graft {
                namespace, size, ..
            } => matches!(earlier,
                Self::Graft { namespace: earlier_namespace, size: earlier_size, .. }
                    if namespace == earlier_namespace && size == earlier_size),
            Self::TextInput {
                content,
                placeholder,
                style,
                hints,
            } => matches!(earlier,
                Self::TextInput {
                    content: earlier_content,
                    placeholder: earlier_placeholder,
                    style: earlier_style,
                    hints: earlier_hints,
                } if content.has_same_layout(earlier_content)
                    && placeholder == earlier_placeholder
                    && text_style_has_same_layout(style, earlier_style)
                    && hints == earlier_hints),
        }
    }
}

impl IconSize {
    fn has_same_layout(&self, earlier: &Self) -> bool {
        match (self, earlier) {
            (Self::Line(style), Self::Line(earlier)) => text_style_has_same_layout(style, earlier),
            (Self::Fixed(fixed), Self::Fixed(earlier)) => fixed == earlier,
            (Self::Line(_), Self::Fixed(_)) | (Self::Fixed(_), Self::Line(_)) => false,
        }
    }
}

impl FieldContent {
    fn has_same_layout(&self, earlier: &Self) -> bool {
        match (self, earlier) {
            (
                Self::Plain { value, lines, .. },
                Self::Plain {
                    value: earlier_value,
                    lines: earlier_lines,
                    ..
                },
            ) => value == earlier_value && lines == earlier_lines,
            (Self::Protected(input), Self::Protected(earlier)) => input.is_built_like(earlier),
            (Self::Plain { .. }, Self::Protected(_)) | (Self::Protected(_), Self::Plain { .. }) => {
                false
            }
        }
    }
}

impl ModifierElement {
    fn has_same_layout(&self, earlier: &Self) -> bool {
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
            Self::Offset(offset) => {
                matches!(earlier, Self::Offset(earlier) if offset.is_built_like(earlier))
            }
            Self::Position(position) => {
                matches!(earlier, Self::Position(earlier) if position.is_built_like(earlier))
            }
            Self::ShownWhen(shown) => {
                matches!(earlier, Self::ShownWhen(earlier) if shown.is_built_like(earlier))
            }
            Self::Background(_) => matches!(earlier, Self::Background(_)),
            Self::ShaderFill { .. } => matches!(earlier, Self::ShaderFill { .. }),
            Self::Border { .. } => matches!(earlier, Self::Border { .. }),
            Self::Clip(_) => matches!(earlier, Self::Clip(_)),
            Self::ClipRect(..) => matches!(earlier, Self::ClipRect(..)),
            Self::Effect { .. } => matches!(earlier, Self::Effect { .. }),
            Self::Backdrop { .. } => matches!(earlier, Self::Backdrop { .. }),
            Self::Shadow { .. } => matches!(earlier, Self::Shadow { .. }),
            Self::Outline { .. } => matches!(earlier, Self::Outline { .. }),
            Self::Material(_) => matches!(earlier, Self::Material(_)),
            Self::MaterialGroup { .. } => matches!(earlier, Self::MaterialGroup { .. }),
            Self::Island(_) => matches!(earlier, Self::Island(_)),
            Self::Opacity(_) => matches!(earlier, Self::Opacity(_)),
            Self::Rotation(_) => matches!(earlier, Self::Rotation(_)),
            Self::AnimatedOffset(_) => matches!(earlier, Self::AnimatedOffset(_)),
            Self::AnimatedOpacity(_) => matches!(earlier, Self::AnimatedOpacity(_)),
            Self::AnimatedRotation(_) => matches!(earlier, Self::AnimatedRotation(_)),
            Self::AnimatedShrink(_) => matches!(earlier, Self::AnimatedShrink(_)),
            Self::AnimatedBackground(_) => matches!(earlier, Self::AnimatedBackground(_)),
            Self::FollowScroll { .. } => matches!(earlier, Self::FollowScroll { .. }),
            Self::Invalid { .. } => false,
        }
    }
}
