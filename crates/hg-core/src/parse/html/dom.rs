//! The bounded DOM: `markup5ever_rcdom` behind a node budget and a nesting limit.
//!
//! html5ever follows the browser algorithm, which is generous with hostile markup: every
//! unclosed formatting element (`<b id=1><b id=2>..`) is rebuilt inside each following
//! paragraph, so a few kilobytes can expand into gigabytes of nodes, and each start tag
//! scans the open elements, so unbounded nesting costs quadratic time. Inserting before
//! a sibling scans the siblings, with the same effect on content misplaced in a table.
//! The tokenizer compares each attribute with all others of its tag before the tree sees
//! any of them, so that cost is timed instead of counted.
//! The sink counts
//! while the tree grows and the feed loop stops as soon as a bound trips; checking the
//! finished tree would be too late.

use std::borrow::Cow;
use std::cell::Cell;
use std::time::{Duration, Instant};

use html5ever::driver::ParseOpts;
use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, ExpandedName, QualName, parse_document};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::error::{Error, ParseError, Result};

/// Elements nested deeper than this are pathological (Blink stops nesting at the same
/// depth; the office XML and rtf walkers refuse there too).
const MAX_DEPTH: usize = 512;

/// The nodes and attributes any document may use, whatever its size.
const BASE_NODES: usize = 1_000_000;

/// Beyond [`BASE_NODES`], one node per this many input bytes. Dense real markup
/// (`<td>1</td>`) needs five bytes per node, so honest documents of any size fit.
const BYTES_PER_NODE: usize = 4;

/// Sibling and attribute comparisons one document may cost: well under a second, and
/// far more than misplaced table content in real pages needs.
const MAX_COMPARISONS: usize = 200_000_000;

/// Merging attributes hashes every existing name, far slower than comparing pointers.
const ATTRIBUTE_COMPARISONS: usize = 32;

/// How long the tokenizer may work without passing anything on. It only holds back while
/// inside one tag or comment, which takes microseconds, or a few milliseconds for a page
/// with megabytes of picture data in an attribute. A clock cannot be fooled by quotes and
/// comments the way a scan ahead of the parser could.
const MAX_SILENCE: Duration = Duration::from_secs(1);

/// Input fed between two budget checks: small, because one chunk of `<p>` tags can
/// still rebuild hundreds of elements per tag before the check runs.
const CHUNK: usize = 512;

/// The node allowance of one source document. Containers (epub, mail) pass one budget
/// through all their html parts, so many small bombs cost no more than a large one.
pub(in crate::parse) struct NodeBudget {
    nodes: usize,
    silence: Duration,
}

impl Default for NodeBudget {
    fn default() -> Self {
        Self {
            nodes: BASE_NODES,
            silence: MAX_SILENCE,
        }
    }
}

/// Parses `html` into a DOM, or refuses with `TooLarge`.
pub(super) fn parse(html: &str, budget: &mut NodeBudget, name: &str) -> Result<RcDom> {
    let allowed = budget.nodes.saturating_add(html.len() / BYTES_PER_NODE);
    let sink = BoundedDom {
        dom: RcDom::default(),
        left: Cell::new(Some(allowed)),
        comparisons: Cell::new(MAX_COMPARISONS),
        too_deep: Cell::new(false),
        heard: Cell::new(false),
    };
    let mut parser = parse_document(sink, ParseOpts::default());
    let mut rest = html;
    while !rest.is_empty() {
        let (chunk, tail) = rest.split_at(rest.ceil_char_boundary(CHUNK));
        let started = Instant::now();
        parser.process(StrTendril::from(chunk));
        let sink = &parser.tokenizer.sink.sink;
        sink.check(name)?;
        if !sink.heard.replace(false) {
            budget.silence = budget
                .silence
                .checked_sub(started.elapsed())
                .ok_or_else(|| too_large(name, "html tag has too many attributes"))?;
        }
        rest = tail;
    }
    let sink = parser.finish();
    // Reaching the end of input can still build nodes.
    budget.nodes = sink.check(name)?;
    Ok(sink.dom)
}

struct BoundedDom {
    dom: RcDom,
    /// Nodes and attributes still allowed; `None` once overdrawn.
    left: Cell<Option<usize>>,
    /// Comparisons still allowed; running out overdraws `left`.
    comparisons: Cell<usize>,
    too_deep: Cell<bool>,
    /// Whether the tokenizer passed anything on since this was last cleared.
    heard: Cell<bool>,
}

fn too_large(name: &str, message: &str) -> Error {
    Error::Parse(ParseError::too_large(name, message))
}

impl BoundedDom {
    /// The remaining allowance, or the refusal once a bound tripped.
    fn check(&self, name: &str) -> Result<usize> {
        let refuse = |message| Err(too_large(name, message));
        if self.too_deep.get() {
            return refuse("html nests deeper than 512 elements");
        }
        match self.left.get() {
            Some(left) => Ok(left),
            None => refuse("html expands past its parsing budget"),
        }
    }

    fn charge(&self, cost: usize) {
        self.heard.set(true);
        self.left
            .set(self.left.get().and_then(|left| left.checked_sub(cost)));
    }

    fn compare(&self, count: usize) {
        match self.comparisons.get().checked_sub(count) {
            Some(rest) => self.comparisons.set(rest),
            None => self.left.set(None),
        }
    }

    /// Accounts for locating `node` among its siblings.
    fn locate(&self, node: &Handle) {
        if let Some(parent) = parent_of(node) {
            self.compare(parent.children.borrow().len());
        }
    }

    fn track_depth(&self, parent: &Handle, child: &NodeOrText<Handle>) {
        if !matches!(child, NodeOrText::AppendNode(_)) {
            return;
        }
        let mut node = parent.clone();
        for _ in 0..MAX_DEPTH {
            match parent_of(&node) {
                Some(above) => node = above,
                None => return,
            }
        }
        self.too_deep.set(true);
    }
}

fn parent_of(node: &Handle) -> Option<Handle> {
    let parent = node.parent.take();
    let above = parent.as_ref().and_then(|parent| parent.upgrade());
    node.parent.set(parent);
    above
}

impl TreeSink for BoundedDom {
    type Handle = Handle;
    type Output = Self;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> Self {
        self
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        self.charge(1 + attrs.len());
        // Once overdrawn the tree is discarded: keep the rest of the chunk cheap.
        let attrs = if self.left.get().is_some() {
            attrs
        } else {
            Vec::new()
        };
        self.dom.create_element(name, attrs, flags)
    }

    fn create_comment(&self, text: StrTendril) -> Handle {
        self.charge(1);
        self.dom.create_comment(text)
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        self.charge(1);
        self.dom.create_pi(target, data)
    }

    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.heard.set(true);
        // Elements were charged when created, and text joins a text node before it
        // (the tokenizer hands over one line or entity at a time).
        if let NodeOrText::AppendText(_) = &child
            && !matches!(
                parent.children.borrow().last().map(|last| &last.data),
                Some(NodeData::Text { .. })
            )
        {
            self.charge(1);
        }
        self.track_depth(parent, &child);
        self.dom.append(parent, child);
    }

    fn append_before_sibling(&self, sibling: &Handle, child: NodeOrText<Handle>) {
        self.charge(1);
        self.locate(sibling);
        self.track_depth(sibling, &child);
        self.dom.append_before_sibling(sibling, child);
    }

    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        prev_element: &Handle,
        child: NodeOrText<Handle>,
    ) {
        self.charge(1);
        self.locate(element);
        self.track_depth(prev_element, &child);
        self.dom
            .append_based_on_parent_node(element, prev_element, child);
    }

    fn add_attrs_if_missing(&self, target: &Handle, attrs: Vec<Attribute>) {
        self.charge(attrs.len());
        if let NodeData::Element { attrs: known, .. } = &target.data {
            self.compare(known.borrow().len().saturating_mul(ATTRIBUTE_COMPARISONS));
        }
        self.dom.add_attrs_if_missing(target, attrs);
    }

    // The error list would grow with the input and nothing reads it.
    fn parse_error(&self, _message: Cow<'static, str>) {}

    fn get_document(&self) -> Handle {
        self.dom.get_document()
    }

    fn elem_name<'a>(&'a self, target: &'a Handle) -> ExpandedName<'a> {
        self.dom.elem_name(target)
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        self.dom
            .append_doctype_to_document(name, public_id, system_id);
    }

    fn get_template_contents(&self, target: &Handle) -> Handle {
        self.dom.get_template_contents(target)
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.dom.same_node(x, y)
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.dom.set_quirks_mode(mode);
    }

    fn remove_from_parent(&self, target: &Handle) {
        self.locate(target);
        self.dom.remove_from_parent(target);
    }

    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        self.dom.reparent_children(node, new_parent);
    }

    fn is_mathml_annotation_xml_integration_point(&self, target: &Handle) -> bool {
        self.dom.is_mathml_annotation_xml_integration_point(target)
    }
}
