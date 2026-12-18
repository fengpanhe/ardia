use crate::scale::px;
use crate::sidebar::row_look;
use crate::window::chrome::Chrome;
use ardia_state::{TabId, tab_tree::TreeIndex};
use ardia_theme::layout::sidebar;
use gpui::{AnyElement, Bounds, IntoElement, Styled, canvas, fill, point, px as gpui_px};
use std::collections::HashMap;

const MAX_INDENT: usize = 96;

pub(super) fn indent(depth: usize, step: u8) -> usize {
    (depth * usize::from(step)).min(MAX_INDENT)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TreeLines {
    parent: Option<usize>,
    continuations: u128,
    to_children: bool,
}

pub(super) fn project(tree: &TreeIndex, step: u8) -> HashMap<TabId, TreeLines> {
    let mut lines = HashMap::new();
    if step == 0 {
        return lines;
    }
    let mut ancestors: Vec<(usize, u128)> = Vec::new();
    for (index, row) in tree.rows.iter().enumerate().filter(|(_, row)| row.visible) {
        ancestors.truncate(row.depth);
        let branch_end = index + row.descendants;
        let parent = row.depth.checked_sub(1).map(|depth| indent(depth, step));
        let mut continuations = 0;
        if let Some(&(parent_end, inherited)) = ancestors.last() {
            continuations = inherited;
            if branch_end < parent_end
                && let Some(column) = parent
            {
                continuations |= 1 << column;
            }
        }
        let to_children = tree
            .rows
            .get(index + 1)
            .is_some_and(|next| next.visible && next.depth == row.depth + 1);
        ancestors.push((branch_end, continuations));
        if parent.is_some() || to_children {
            lines.insert(
                row.id.clone(),
                TreeLines {
                    parent,
                    continuations,
                    to_children,
                },
            );
        }
    }
    lines
}

impl TreeLines {
    pub(super) fn render(self, c: &Chrome, indent: f32) -> AnyElement {
        let color = c.p.text_secondary.opacity(0.5);
        let icon_radius = px(row_look::icon_size(c) * 0.5);
        let padding = px(sidebar::ROW_CONTENT_LEFT);
        let unit = px(1.0);
        let half_gap = px(sidebar::row_gap()) * 0.5;
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let stroke = gpui_px(1.0 / window.scale_factor());
                let center = bounds.center().y;
                let top = bounds.top() - half_gap;
                let bottom = bounds.bottom() + half_gap;
                let x = |offset: f32| {
                    bounds.left() + padding + icon_radius + unit * offset - stroke * 0.5
                };
                let mut vertical = |x, from, to| {
                    window.paint_quad(fill(
                        Bounds::from_corners(point(x, from), point(x + stroke, to)),
                        color,
                    ));
                };
                let mut continuations = self.continuations;
                while continuations != 0 {
                    let column = continuations.trailing_zeros();
                    continuations &= continuations - 1;
                    vertical(x(column as f32), top, bottom);
                }
                if let Some(parent) = self
                    .parent
                    .filter(|column| self.continuations & (1 << column) == 0)
                {
                    vertical(x(parent as f32), top, center + stroke * 0.5);
                }
                if self.to_children && self.continuations & (1 << indent as usize) == 0 {
                    vertical(x(indent), center + icon_radius, bottom);
                }
                if let Some(parent) = self.parent {
                    let left = x(parent as f32) + stroke;
                    let right = bounds.left() + padding + unit * indent;
                    if left < right {
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                point(left, center - stroke * 0.5),
                                point(right, center + stroke * 0.5),
                            ),
                            color,
                        ));
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}
