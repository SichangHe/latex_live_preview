//! The browser viewer's choice of which PDF shows each page and which pages to redraw; see
//! `docs/viewer.md`. Compiled to WASM for `viewer/viewer.js`.
use crate::sched::{Gen, Kind};
use vstd::prelude::*;

/// Which loaded PDF shows each page, what each page currently shows, and every generation's
/// first changed page, so redraws are exact whatever order PDFs load in.
#[derive(Default)]
pub struct Viewer {
    pub done: Option<Doc>,
    /// PDFs newer than `done`, oldest first, each with more pages than all newer ones: a new
    /// partial may not reach a page yet that an older one already shows with recent edits
    partials: Vec<Doc>,
    /// (generation, first changed page) of every PDF message received
    history: Vec<(Gen, u64)>,
    /// generation shown by each page (index = page - 1), if drawn
    shown: Vec<Option<Gen>>,
}

verus! {

/// A loaded PDF.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Doc {
    pub generation: Gen,
    pub n_pages: u64,
}


/// Whether page `page` drawn from generation `shown` may differ from generation `src`: some
/// generation strictly after the older and up to the newer changed a page at or before it.
pub open spec fn differs_spec(history: Seq<(u64, u64)>, shown: u64, src: u64, page: u64) -> bool {
    shown != src && exists|k: int| 0 <= k < history.len()
        && #[trigger] history[k].0 > (if shown < src { shown } else { src })
        && history[k].0 <= (if shown < src { src } else { shown })
        && history[k].1 <= page
}

pub fn differs(history: &[(u64, u64)], shown: u64, src: u64, page: u64) -> (r: bool)
    ensures r == differs_spec(history@, shown, src, page),
{
    if shown == src {
        return false;
    }
    let (lo, hi) = if shown < src { (shown, src) } else { (src, shown) };
    let mut k = 0;
    while k < history.len()
        invariant
            k <= history.len(),
            lo == (if shown < src { shown } else { src }),
            hi == (if shown < src { src } else { shown }),
            forall|j: int| 0 <= j < k ==> !(#[trigger] history[j].0 > lo && history[j].0 <= hi && history[j].1 <= page),
        decreases history.len() - k,
    {
        let (g, fc) = history[k];
        if g > lo && g <= hi && fc <= page {
            return true;
        }
        k += 1;
    }
    false
}

pub open spec fn has_page(doc: Doc, page: u64) -> bool {
    1 <= page && page <= doc.n_pages
}

/// Which loaded PDF shows page `page` (1-based): the newest that has it.
pub fn source_for(done: Option<Doc>, partials: &[Doc], page: u64) -> (r: Option<Doc>)
    ensures
        r is Some ==> has_page(r->0, page),
        r is Some ==> (r == done || exists|k: int| 0 <= k < partials@.len() && r->0 == #[trigger] partials@[k]),
        done is Some && has_page(done->0, page) ==> r is Some && done->0.generation <= r->0.generation,
        forall|k: int| 0 <= k < partials@.len() && has_page(#[trigger] partials@[k], page)
            ==> r is Some && partials@[k].generation <= r->0.generation,
{
    if page == 0 {
        return None;
    }
    let mut best: Option<Doc> = match done {
        Some(d) if page <= d.n_pages => done,
        _ => None,
    };
    let mut i: usize = 0;
    while i < partials.len()
        invariant
            page >= 1,
            i <= partials@.len(),
            best is Some ==> has_page(best->0, page),
            best is Some ==> (best == done || exists|k: int| 0 <= k < partials@.len() && best->0 == #[trigger] partials@[k]),
            done is Some && has_page(done->0, page) ==> best is Some && done->0.generation <= best->0.generation,
            forall|k: int| 0 <= k < i && has_page(#[trigger] partials@[k], page)
                ==> best is Some && partials@[k].generation <= best->0.generation,
        decreases partials@.len() - i,
    {
        let p = partials[i];
        if page <= p.n_pages {
            let newer = match best {
                Some(b) => p.generation > b.generation,
                None => true,
            };
            if newer {
                best = Some(p);
            }
        }
        i += 1;
    }
    best
}

} // verus!

impl Viewer {
    /// The server announced PDF `generation` whose pages before `first_changed` are unchanged.
    pub fn on_message(&mut self, generation: Gen, first_changed: u64) {
        if !self.history.contains(&(generation, first_changed)) {
            self.history.push((generation, first_changed));
        }
    }

    /// PDF `generation` (`kind`) with `n_pages` pages finished loading; returns whether to use it.
    /// Older PDFs than the newest one in use of that kind, partials no newer than the done PDF, and
    /// shorter partials of the same generation, are not. Afterwards `uses` tells which PDFs are
    /// still needed.
    pub fn on_loaded(&mut self, kind: Kind, generation: Gen, n_pages: u64) -> bool {
        let done = self.done.map(|d| d.generation);
        let doc = Doc {
            generation,
            n_pages,
        };
        match kind {
            Kind::Done if done.is_some_and(|d| d > generation) => return false,
            Kind::Done => {
                self.done = Some(doc);
                self.partials.retain(|p| p.generation > generation);
            }
            Kind::Partial => {
                if done.is_some_and(|d| d >= generation)
                    || self.partials.last().is_some_and(|p| {
                        p.generation > generation
                            || (p.generation == generation && p.n_pages > n_pages)
                    })
                {
                    return false;
                }
                self.partials.retain(|p| p.n_pages > n_pages);
                self.partials.push(doc);
            }
        }
        let n = self.n_pages() as usize;
        self.shown.resize(n, None);
        self.prune();
        true
    }

    /// Whether PDF `generation` is still in use.
    pub fn uses(&self, generation: Gen) -> bool {
        self.done
            .iter()
            .chain(&self.partials)
            .any(|d| d.generation == generation)
    }

    /// Pages to lay out.
    pub fn n_pages(&self) -> u64 {
        let docs = self.done.iter().chain(&self.partials);
        docs.map(|d| d.n_pages).max().unwrap_or(0)
    }

    pub fn source(&self, page: u64) -> Option<Doc> {
        source_for(self.done, &self.partials, page)
    }

    /// Whether page `page` must be drawn (again).
    pub fn needs_redraw(&self, page: u64) -> bool {
        let Some(src) = self.source(page) else {
            return false;
        };
        match self.shown.get(page as usize - 1).copied().flatten() {
            None => true,
            Some(g) => differs(&self.history, g, src.generation, page),
        }
    }

    /// Page `page` now shows generation `generation`.
    pub fn drawn(&mut self, page: u64, generation: Gen) {
        if let Some(s) = self.shown.get_mut(page as usize - 1) {
            *s = Some(generation);
        }
    }

    /// Forgets pages' drawings, e.g. after a zoom change.
    pub fn invalidate(&mut self) {
        self.shown.iter_mut().for_each(|s| *s = None);
    }

    /// Drops history no longer needed: entries at or before every generation that is shown or
    /// could still be used. Until a done PDF is in use, a PDF of any generation could still
    /// arrive (loads finish in any order), so nothing is dropped.
    fn prune(&mut self) {
        let Some(d) = self.done else {
            return;
        };
        let shown = self.shown.iter().flatten().copied();
        let oldest = shown.fold(d.generation, Gen::min);
        self.history.retain(|(g, _)| *g > oldest);
    }
}
