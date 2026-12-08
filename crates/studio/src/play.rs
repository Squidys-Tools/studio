//! Film-script playback on one loaded copy.
//!
//! Copies have no scripts, so this player declares the state the film reached at one
//! time in the DOM and lets ordinary copy CSS do the rest. It mutates the same
//! document for every frame and only repaints when that applied state changed.

use blitz_dom::{local_name, ns, qual_name, Attribute, LocalName, NodeId, QualName, ScrollBehavior};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::copy::{measure_anchor_boxes, render_document_color, render_document_copy, CopyRender};
use crate::raster::{load_document, Raster};

/// Length of the visual press after a click fires: a visible pressed beat, not a
/// physical input model.
pub const PRESS_SECONDS: f64 = 0.12;

/// Cumulative timing and repaint counters for one copy player.
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyProfile {
    pub frames: u64,
    pub applies: u64,
    pub paints: u64,
    pub apply: Duration,
    pub layout: Duration,
    pub paint: Duration,
}

// The twin's macOS-like arrow, in twin CSS px, with its hotspot at the tip.
const ARROW_PATH: &str = "M4.5 1.5 L4.5 27.5 L10 22.5 L13.8 31 L17.3 29.2 L13.5 21 L21 20.5 Z";
const ARROW_HOTSPOT: [f64; 2] = [4.5, 1.5];

fn qname(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

fn attr(name: &'static str, value: &str) -> Attribute {
    Attribute {
        name: QualName::new(None, ns!(), LocalName::from(name)),
        value: value.to_string(),
    }
}

fn svg_attr(name: &'static str, value: &str) -> Attribute {
    Attribute {
        name: QualName::new(None, ns!(), LocalName::from(name)),
        value: value.to_string(),
    }
}

fn css_num(v: f64) -> String {
    let mut s = format!("{v:.5}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

/// Custom properties the copy reads with `var(--name)`, from its HTML and its local
/// stylesheets. Time vars change every frame, so the player sets (and hashes) only the
/// ones a copy reads; otherwise no frame after the first could reuse a raster.
fn read_vars(input: &Path, html: &str) -> BTreeSet<String> {
    let mut sources = vec![html.to_string()];
    for part in html.split("href=").skip(1) {
        let quote = part.chars().next();
        let Some(q @ ('"' | '\'')) = quote else { continue };
        let Some(href) = part[1..].split(q).next() else { continue };
        if href.ends_with(".css") && !href.contains("://") {
            let path = input.parent().unwrap_or(Path::new(".")).join(href);
            if let Ok(css) = std::fs::read_to_string(path) {
                sources.push(css);
            }
        }
    }
    let mut out = BTreeSet::new();
    for source in &sources {
        for part in source.split("var(").skip(1) {
            let name: String = part
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if name.starts_with("--") {
                out.insert(name);
            }
        }
    }
    out
}

fn since_var(id: &str) -> String {
    format!("--since-{id}")
}

fn applied_hash(frame: &film::Frame, script: &film::ScriptState, reads: &BTreeSet<String>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if reads.contains("--t") {
        frame.get("twinTime").to_bits().hash(&mut h);
    }
    for (id, at) in &script.fired_actions {
        id.hash(&mut h);
        if reads.contains(&since_var(id)) {
            (frame.t - at).to_bits().hash(&mut h);
        }
    }
    if let Some(pointer) = script.pointer {
        pointer[0].to_bits().hash(&mut h);
        pointer[1].to_bits().hash(&mut h);
    }
    for (target, text) in &script.typed {
        target.hash(&mut h);
        text.hash(&mut h);
    }
    for (target, scroll) in &script.scroll {
        target.hash(&mut h);
        scroll.to_bits().hash(&mut h);
    }
    if let Some(click) = active_click(script, frame.t) {
        click.target.hash(&mut h);
        click.at.to_bits().hash(&mut h);
    }
    script.route.hash(&mut h);
    h.finish()
}

fn active_click<'a>(script: &'a film::ScriptState, t: f64) -> Option<&'a film::ClickState> {
    script
        .clicks
        .iter()
        .rev()
        .find(|click| t >= click.at && t < click.at + PRESS_SECONDS)
}

fn scan_anchor(document: &blitz_html::HtmlDocument, name: &str) -> Option<NodeId> {
    document.tree().iter().find_map(|(id, node)| {
        (node.attr(LocalName::from("data-anchor")) == Some(name)).then_some(id)
    })
}

fn copy_anchor_boxes(copy: &CopyRender) -> BTreeMap<String, ([f64; 4], [f64; 4])> {
    copy.anchors
        .iter()
        .map(|anchor| (anchor.name.clone(), (anchor.border_box, anchor.clip)))
        .collect()
}

struct TypedBaseline {
    input: bool,
    original: String,
}

/// Plays film script state on one already parsed copy.
///
/// `frame()` intentionally returns only the composited copy raster; the film renderer
/// can wrap it as its twin source. `frame_layers()` is the expensive inspection path
/// used by `studio copy` and tests that need anchor/id/text layers.
pub struct CopyPlayer {
    document: blitz_html::HtmlDocument,
    width: u32,
    height: u32,
    scale: f32,
    layout_ms: u128,
    root: NodeId,
    pointer_node: NodeId,
    anchors: film::Anchors,
    applied_key: Option<u64>,
    color_cache: Option<Raster>,
    layers_cache: Option<CopyRender>,
    pub color_renders: usize,
    pub layer_renders: usize,
    pub profile: CopyProfile,
    class_baselines: HashMap<NodeId, String>,
    applied_classes: HashMap<NodeId, BTreeSet<String>>,
    since_vars: BTreeSet<String>,
    /// Custom properties the copy reads; see `read_vars`.
    reads: BTreeSet<String>,
    route: Option<String>,
    typed: HashMap<String, (NodeId, TypedBaseline)>,
    typed_values: HashMap<String, String>,
    caret_nodes: HashMap<String, NodeId>,
    scroll_nodes: HashMap<String, NodeId>,
}

impl CopyPlayer {
    pub fn load(input: &Path, width: u32, height: u32, scale: f32) -> Self {
        let loaded = load_document(input, width, height, scale);
        let reads = read_vars(input, &loaded.html);
        let mut document = loaded.document;
        let root = document.root_element().id;
        let body = document
            .query_selector("body")
            .expect("body selector should parse")
            .expect("copy must contain a body");
        let pointer_node = {
            let mut mutator = document.mutate();
            let div = mutator.create_element(
                qual_name!("div", html),
                vec![
                    attr("data-anchor", "pointer"),
                    attr(
                        "style",
                        "position:fixed;left:0;top:0;width:22px;height:32px;z-index:2147483647;pointer-events:none;overflow:visible;display:none;transform:translate(-100px,-100px)",
                    ),
                ],
            );
            let svg = mutator.create_element(
                qual_name!("svg", svg),
                vec![
                    svg_attr("width", "22"),
                    svg_attr("height", "32"),
                    svg_attr("viewBox", "0 0 22 32"),
                ],
            );
            let path = mutator.create_element(
                qual_name!("path", svg),
                vec![
                    svg_attr("d", ARROW_PATH),
                    svg_attr("fill", "#000"),
                    svg_attr("stroke", "#fff"),
                    svg_attr("stroke-width", "2"),
                    svg_attr("stroke-linejoin", "round"),
                    svg_attr("paint-order", "stroke"),
                ],
            );
            mutator.append_children(svg, &[path]);
            mutator.append_children(div, &[svg]);
            mutator.append_children(body, &[div]);
            div
        };
        document.resolve(0.0);
        let boxes = measure_anchor_boxes(&mut document, width, height, scale);
        let anchors = film::Anchors {
            boxes: boxes
                .into_iter()
                .map(|(name, (border, _clip))| (name, border.map(|v| v / f64::from(scale))))
                .collect(),
            lenient: false,
        };
        Self {
            document,
            width,
            height,
            scale,
            layout_ms: loaded.layout_ms,
            root,
            pointer_node,
            anchors,
            applied_key: None,
            color_cache: None,
            layers_cache: None,
            color_renders: 0,
            layer_renders: 0,
            profile: CopyProfile::default(),
            class_baselines: HashMap::new(),
            applied_classes: HashMap::new(),
            since_vars: BTreeSet::new(),
            reads,
            route: None,
            typed: HashMap::new(),
            typed_values: HashMap::new(),
            caret_nodes: HashMap::new(),
            scroll_nodes: HashMap::new(),
        }
    }

    /// Copy-relative anchor boxes in CSS px. `@name` reads and pointer targeting use
    /// the same boxes, so selector and anchor targeting agree.
    pub fn anchors(&self) -> film::Anchors {
        self.anchors.clone()
    }

    /// Render the composited copy raster for one film frame.
    pub fn frame(&mut self, frame: &film::Frame, script: &film::ScriptState) -> Raster {
        self.profile.frames += 1;
        let key = applied_hash(frame, script, &self.reads);
        self.ensure_applied(key, frame, script);
        if self.color_cache.is_none() {
            let paint_start = Instant::now();
            let (raster, boxes) = render_document_color(
                &mut self.document,
                self.width,
                self.height,
                self.scale,
                self.layout_ms,
            );
            self.profile.paint += paint_start.elapsed();
            self.profile.paints += 1;
            self.update_anchor_boxes(boxes);
            self.color_cache = Some(raster);
            self.color_renders += 1;
        }
        self.color_cache.as_ref().unwrap().clone()
    }

    /// Render the full copy layer set for one film frame.
    pub fn frame_layers(&mut self, frame: &film::Frame, script: &film::ScriptState) -> CopyRender {
        self.profile.frames += 1;
        let key = applied_hash(frame, script, &self.reads);
        self.ensure_applied(key, frame, script);
        if self.layers_cache.is_none() {
            let paint_start = Instant::now();
            let painted = render_document_copy(
                &mut self.document,
                self.width,
                self.height,
                self.scale,
                self.layout_ms,
            );
            self.profile.paint += paint_start.elapsed();
            self.profile.paints += 1;
            let copy = painted.copy;
            self.update_anchor_boxes(copy_anchor_boxes(&copy));
            self.color_cache = Some(copy.color.clone());
            self.layers_cache = Some(copy);
            self.layer_renders += 1;
        }
        self.layers_cache.as_ref().unwrap().clone()
    }

    fn update_anchor_boxes(&mut self, boxes: BTreeMap<String, ([f64; 4], [f64; 4])>) {
        self.anchors = film::Anchors {
            boxes: boxes
                .into_iter()
                .map(|(name, (border, _clip))| (name, border.map(|v| v / f64::from(self.scale))))
                .collect(),
            lenient: false,
        };
    }

    /// DOM state used by integration tests to verify that film playback reached the copy.
    #[doc(hidden)]
    pub fn debug_state(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let root_node = &self.document.tree()[self.root];
        out.insert(
            "root-class".into(),
            root_node.attr(LocalName::from("class")).unwrap_or("").to_string(),
        );
        if let Some(route) = root_node.attr(LocalName::from("data-route")) {
            out.insert("route".into(), route.to_string());
        }
        for (target, value) in &self.typed_values {
            out.insert(format!("typed:{target}"), value.clone());
        }
        for (_id, node) in self.document.tree().iter() {
            if let Some(anchor) = node.attr(LocalName::from("data-anchor")) {
                out.insert(
                    format!("anchor-class:{anchor}"),
                    node.attr(LocalName::from("class")).unwrap_or("").to_string(),
                );
            }
        }
        out
    }

    fn target_node(&mut self, target: &str) -> NodeId {
        let found = if let Some(anchor) = target.strip_prefix('@') {
            scan_anchor(&self.document, anchor)
        } else {
            self.document
                .query_selector(target)
                .unwrap_or_else(|err| panic!("invalid film target selector {target:?}: {err:?}"))
        };
        found.unwrap_or_else(|| panic!("film target {target:?} is not in the copy"))
    }

    fn ensure_applied(&mut self, key: u64, frame: &film::Frame, script: &film::ScriptState) {
        if self.applied_key == Some(key) {
            return;
        }
        let apply_start = Instant::now();
        self.apply(frame, script);
        self.profile.apply += apply_start.elapsed();
        self.profile.applies += 1;
        self.applied_key = Some(key);
        self.color_cache = None;
        self.layers_cache = None;
    }

    fn resolve_document(&mut self) {
        let layout_start = Instant::now();
        self.document.resolve(0.0);
        self.profile.layout += layout_start.elapsed();
    }

    fn apply(&mut self, frame: &film::Frame, script: &film::ScriptState) {
        let twin_time = frame.get("twinTime");
        let active = active_click(script, frame.t).cloned();
        self.sync_root(twin_time, frame.t, script);
        self.sync_typed(script);
        self.resolve_document();
        self.sync_scroll(script);

        let hit_chain = script.pointer.and_then(|pointer| {
            Some(
                self.document
                    .elements_from_point(pointer[0] as f32, pointer[1] as f32),
            )
        });
        let active_chain = active.as_ref().map(|click| {
            let target = self.target_node(&click.target);
            let Some(rect) = self.document.get_client_bounding_rect(target) else {
                return Vec::new();
            };
            let x = (rect.x + rect.width / 2.0) as f32;
            let y = (rect.y + rect.height / 2.0) as f32;
            self.document.elements_from_point(x, y)
        });
        self.sync_pointer(script.pointer);
        self.sync_classes(script, hit_chain.as_deref(), active_chain.as_deref());
        self.resolve_document();
    }

    fn sync_root(&mut self, twin_time: f64, frame_t: f64, script: &film::ScriptState) {
        let root = self.root;
        let current: BTreeMap<String, String> = script
            .fired_actions
            .iter()
            .map(|(id, at)| (since_var(id), css_num((frame_t - at).max(0.0))))
            .filter(|(name, _)| self.reads.contains(name))
            .collect();
        let old: Vec<String> = self
            .since_vars
            .iter()
            .filter(|name| !current.contains_key(*name))
            .cloned()
            .collect();
        let route = script.route.clone();
        let route_changed = route != self.route;
        let mut mutator = self.document.mutate();
        if self.reads.contains("--t") {
            mutator.set_style_property(root, "--t", &css_num(twin_time));
        }
        for (name, value) in current {
            mutator.set_style_property(root, &name, &value);
        }
        for name in old {
            mutator.remove_style_property(root, &name);
        }
        if route_changed {
            if let Some(route) = route.clone() {
                mutator.set_attribute(root, qname("data-route"), &route);
            } else {
                mutator.clear_attribute(root, qname("data-route"));
            }
        }
        drop(mutator);
        self.since_vars = script
            .fired_actions
            .keys()
            .map(|id| since_var(id))
            .filter(|name| self.reads.contains(name))
            .collect();
        self.route = route;
    }

    fn inner_html(document: &blitz_html::HtmlDocument, node_id: NodeId) -> String {
        document.tree()[node_id]
            .children
            .iter()
            .map(|child| document.tree()[*child].outer_html())
            .collect()
    }

    fn typed_node(&mut self, target: &str) -> (NodeId, bool, String) {
        if let Some((node, baseline)) = self.typed.get(target) {
            return (*node, baseline.input, baseline.original.clone());
        }
        let node = self.target_node(target);
        let element = self.document.tree()[node].element_data();
        // Layout only constructs an input editor after the control becomes visible. A
        // copy may legitimately hide its typed target until a click, so input-ness has
        // to come from the markup rather than from whether that editor exists yet.
        let input = element.is_some_and(|el| {
            el.name.local == local_name!("textarea")
                || (el.name.local == local_name!("input")
                    && matches!(
                        el.attr(local_name!("type")),
                        None | Some("text" | "password" | "email" | "number" | "search" | "tel" | "url")
                    ))
        });
        let original = if input {
            element
                .and_then(|el| el.text_input_data())
                .map(|data| data.editor.text().to_string())
                .or_else(|| element.and_then(|el| el.attr(local_name!("value"))).map(str::to_string))
                .unwrap_or_default()
        } else {
            Self::inner_html(&self.document, node)
        };
        self.typed.insert(
            target.to_string(),
            (
                node,
                TypedBaseline {
                    input,
                    original: original.clone(),
                },
            ),
        );
        (node, input, original)
    }

    fn sync_typed(&mut self, script: &film::ScriptState) {
        let desired: BTreeMap<String, String> = script.typed.clone();
        let mut targets: BTreeSet<String> = self.typed.keys().cloned().collect();
        targets.extend(desired.keys().cloned());
        self.caret_nodes.clear();
        for target in targets {
            let (node, input, original) = self.typed_node(&target);
            if let Some(prefix) = desired.get(&target) {
                if self.typed_values.get(&target) != Some(prefix) {
                    let mut mutator = self.document.mutate();
                    if input {
                        mutator.set_attribute(node, qual_name!("value"), prefix);
                    } else {
                        mutator.set_inner_html(node, "");
                        let text = mutator.create_text_node(prefix);
                        mutator.append_children(node, &[text]);
                    }
                    mutator.set_style_property(
                        node,
                        "--caret",
                        &prefix.chars().count().to_string(),
                    );
                    self.typed_values.insert(target.clone(), prefix.clone());
                }
                self.caret_nodes.insert(target.clone(), node);
            } else {
                if self.typed_values.remove(&target).is_some() {
                    let mut mutator = self.document.mutate();
                    if input {
                        mutator.set_attribute(node, qual_name!("value"), &original);
                    } else {
                        mutator.set_inner_html(node, &original);
                    }
                    mutator.remove_style_property(node, "--caret");
                }
                self.typed.remove(&target);
            }
        }
    }

    fn sync_scroll(&mut self, script: &film::ScriptState) {
        let mut targets: BTreeSet<String> = self.scroll_nodes.keys().cloned().collect();
        targets.extend(script.scroll.keys().cloned());
        for target in targets {
            let node = match self.scroll_nodes.get(&target).copied() {
                Some(node) => node,
                None => {
                    let node = self.target_node(&target);
                    self.scroll_nodes.insert(target.clone(), node);
                    node
                }
            };
            let offset_y = script.scroll.get(&target).copied().unwrap_or(0.0);
            self.document
                .scroll_to(node, 0.0, offset_y, ScrollBehavior::Instant);
        }
    }

    fn sync_pointer(&mut self, pointer: Option<[f64; 2]>) {
        let node = self.pointer_node;
        let mut mutator = self.document.mutate();
        if let Some(pointer) = pointer {
            let x = css_num(pointer[0] - ARROW_HOTSPOT[0]);
            let y = css_num(pointer[1] - ARROW_HOTSPOT[1]);
            mutator.set_style_property(node, "transform", &format!("translate({x}px,{y}px)"));
            mutator.remove_style_property(node, "display");
        } else {
            mutator.set_style_property(node, "display", "none");
        }
    }

    fn baseline_class(&mut self, node: NodeId) -> String {
        if let Some(class) = self.class_baselines.get(&node) {
            return class.clone();
        }
        let class = self.document.tree()[node]
            .attr(LocalName::from("class"))
            .unwrap_or("")
            .to_string();
        self.class_baselines.insert(node, class.clone());
        class
    }

    fn sync_classes(
        &mut self,
        script: &film::ScriptState,
        hit_chain: Option<&[NodeId]>,
        active_chain: Option<&[NodeId]>,
    ) {
        let mut desired: HashMap<NodeId, BTreeSet<String>> = HashMap::new();
        let did: BTreeSet<String> = script
            .fired_actions
            .keys()
            .map(|id| format!("did-{id}"))
            .collect();
        if !did.is_empty() {
            desired.insert(self.root, did);
        }
        for (_, node) in self.caret_nodes.iter() {
            desired
                .entry(*node)
                .or_default()
                .insert("is-focused".into());
        }
        if let Some(hit_chain) = hit_chain {
            for hit in hit_chain {
                if *hit == self.pointer_node {
                    continue;
                }
                desired.entry(*hit).or_default().insert("is-hover".into());
            }
        }
        if let Some(active_chain) = active_chain {
            for hit in active_chain {
                if *hit != self.pointer_node {
                    desired.entry(*hit).or_default().insert("is-active".into());
                }
            }
        }

        let mut nodes: BTreeSet<NodeId> = self.applied_classes.keys().copied().collect();
        nodes.extend(desired.keys().copied());
        let mut updates = Vec::new();
        for node in nodes {
            let baseline = self.baseline_class(node);
            let dynamic = desired.get(&node).cloned().unwrap_or_default();
            let mut tokens: Vec<String> = baseline
                .split_ascii_whitespace()
                .map(str::to_string)
                .collect();
            for class in dynamic.iter() {
                if !tokens.iter().any(|token| token == class) {
                    tokens.push(class.clone());
                }
            }
            let class_attr = tokens.join(" ");
            let unchanged = self.document.tree()[node]
                .attr(LocalName::from("class"))
                .unwrap_or("")
                == class_attr;
            updates.push((node, class_attr, dynamic, unchanged));
        }
        {
            let mut mutator = self.document.mutate();
            for (node, class_attr, _, unchanged) in &updates {
                if *unchanged {
                    continue;
                }
                if class_attr.is_empty() {
                    mutator.clear_attribute(*node, qual_name!("class"));
                } else {
                    mutator.set_attribute(*node, qual_name!("class"), class_attr);
                }
            }
        }
        self.applied_classes = updates
            .into_iter()
            .filter_map(|(node, _, dynamic, _)| (!dynamic.is_empty()).then_some((node, dynamic)))
            .collect();
    }
}
