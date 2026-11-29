//! The browser viewer's choice of which PDF shows each page and which pages to redraw; see
//! `docs/viewer.md`. Compiled to WASM for `viewer/viewer.js`.
use crate::sched::{Gen, Kind};
use vstd::prelude::*;

/// Which loaded PDF shows each page, what each page currently shows, and every generation's
/// first changed page, so redraws are exact whatever order PDFs load in.
#[derive(Default)]
pub struct Viewer {
    pub done: Option<Doc>,
    pub partial: Option<Doc>,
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

/// Which loaded PDF shows page `page` (1-based): the partial if it is newer and has the page,
/// else the done PDF if it has it, else the partial if it has it.
pub fn source_for(done: Option<Doc>, partial: Option<Doc>, page: u64) -> (r: Option<Doc>)
    ensures
        r is Some ==> 1 <= page && page <= r->0.n_pages,
        r is Some ==> (r == done || r == partial),
        r is None ==> !(done is Some && 1 <= page && page <= done->0.n_pages)
            && !(partial is Some && 1 <= page && page <= partial->0.n_pages),
{
    if page == 0 {
        return None;
    }
    match (done, partial) {
        (Some(d), Some(p)) => {
            if p.generation > d.generation && page <= p.n_pages {
                Some(p)
            } else if page <= d.n_pages {
                Some(d)
            } else if page <= p.n_pages {
                Some(p)
            } else {
                None
            }
        },
        (Some(d), None) => if page <= d.n_pages { Some(d) } else { None },
        (None, Some(p)) => if page <= p.n_pages { Some(p) } else { None },
        (None, None) => None,
    }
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
    /// Older PDFs than the one in use, and shorter partials of the same generation, are not.
    pub fn on_loaded(&mut self, kind: Kind, generation: Gen, n_pages: u64) -> bool {
        let slot = match kind {
            Kind::Done => &mut self.done,
            Kind::Partial => &mut self.partial,
        };
        if let Some(cur) = slot
            && (cur.generation > generation
                || (cur.generation == generation && cur.n_pages > n_pages))
        {
            return false;
        }
        *slot = Some(Doc {
            generation,
            n_pages,
        });
        let n = self.n_pages() as usize;
        self.shown.resize(n, None);
        self.prune();
        true
    }

    /// Pages to lay out.
    pub fn n_pages(&self) -> u64 {
        let p = match (self.partial, self.done) {
            (Some(p), Some(d)) if p.generation > d.generation => p.n_pages,
            (Some(p), None) => p.n_pages,
            _ => 0,
        };
        p.max(self.done.map_or(0, |d| d.n_pages))
    }

    pub fn source(&self, page: u64) -> Option<Doc> {
        source_for(self.done, self.partial, page)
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
    /// could still be used. Until both a done and a partial PDF are in use, a PDF of any
    /// generation could still arrive (loads finish in any order), so nothing is dropped.
    fn prune(&mut self) {
        let (Some(d), Some(p)) = (self.done, self.partial) else {
            return;
        };
        let shown = self.shown.iter().flatten().copied();
        let oldest = shown.chain([d.generation, p.generation]).min().unwrap_or(0);
        self.history.retain(|(g, _)| *g > oldest);
    }
}
