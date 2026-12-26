//! The model lists the window holds, and their refresh. `globe_engine::models` reads them.

use crate::accounts::Provider;
use globe_core::runtime::Own;
pub(crate) use globe_engine::models as engine;
pub(crate) use globe_engine::models::{Entry, Group, Model, State};
use globe_engine::{
    engine::Engine,
    models::{Answer, load},
};
use gpui::{App, AppContext, BorrowAppContext, Global};
use std::{
    collections::HashSet,
    ops::{Deref, DerefMut},
};

pub(crate) struct Catalog {
    lists: engine::Catalog,
    refreshing: HashSet<Provider>,
    /// Every refresh asked for, since tests don't run the CLIs.
    #[cfg(test)]
    pub asked: usize,
}

impl Global for Catalog {}

/// Hands the engine a copy, which it reads on its own threads.
pub fn share(engine: &Engine, cx: &App) {
    engine.set_models((**cx.global::<Catalog>()).clone());
}

impl Deref for Catalog {
    type Target = engine::Catalog;

    fn deref(&self) -> &engine::Catalog {
        &self.lists
    }
}

impl DerefMut for Catalog {
    fn deref_mut(&mut self) -> &mut engine::Catalog {
        &mut self.lists
    }
}

/// Lets Claude Code have this much of the user's own setup from the next prompt on, and asks
/// it which commands that brings.
pub(crate) fn use_own(own: Own, cx: &mut App) {
    if cx.global::<Catalog>().own() != own {
        cx.update_global(|catalog: &mut Catalog, _| catalog.set_own(own));
        refresh(cx);
    }
}

pub(crate) fn name(model: &Model, cx: &App) -> String {
    cx.global::<Catalog>().name(model)
}

pub(crate) fn initialize(cx: &mut App) {
    #[cfg(not(test))]
    let lists = engine::Catalog::loading();
    #[cfg(test)]
    let lists = engine::Catalog::sample();
    cx.set_global(Catalog {
        lists,
        refreshing: HashSet::new(),
        #[cfg(test)]
        asked: 0,
    });
}

/// Asks both CLIs again in the background, also how much of the user's plan is used. The
/// current lists stay in use until they answer.
pub(crate) fn refresh(cx: &mut App) {
    #[cfg(test)]
    {
        cx.global_mut::<Catalog>().asked += 1;
    }
    if cx.background_executor().is_test() {
        return;
    }
    for provider in [Provider::Claude, Provider::Codex] {
        let catalog = cx.global_mut::<Catalog>();
        if !catalog.refreshing.insert(provider) {
            continue;
        }
        let own = catalog.own();
        let known = catalog.groups().iter().filter(|g| g.provider == provider);
        let known = known.flat_map(|g| g.entries.clone()).collect();
        cx.spawn(async move |cx| {
            let (publish, answers) = async_channel::unbounded();
            let work = cx.background_spawn(async move { load(provider, own, known, &publish) });
            while let Ok(answer) = answers.recv().await {
                cx.update(|cx| match answer {
                    Answer::Models(groups) => cx.update_global(|catalog: &mut Catalog, _| {
                        catalog.accept(provider, Ok(groups))
                    }),
                    Answer::Limits(limits) => crate::usage::listed(provider, limits, cx),
                });
            }
            let failed = work.await.err();
            cx.update(|cx| {
                let changed = cx.update_global(|catalog: &mut Catalog, _| {
                    catalog.refreshing.remove(&provider);
                    if let Some(reason) = failed {
                        catalog.accept(provider, Err(reason));
                    }
                    catalog.own() != own
                });
                if changed {
                    // The user chose while the CLI was answering, so its commands are old.
                    refresh(cx);
                }
            });
        })
        .detach();
    }
}
