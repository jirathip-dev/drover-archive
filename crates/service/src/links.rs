use crate::Service;
use drover_core::config::Config;
use std::sync::Arc;

impl Service {
    pub(crate) fn links(self: &Arc<Self>) {
        if let Ok(c) = Config::load(&self.ctx.config) {
            let (me, name) = (self.clone(), drover_core::link::name(&c));
            std::thread::spawn(move || drover_core::link::run(&me.ctx, me.r, &name, me.clock));
        }
        let me = self.clone();
        std::thread::spawn(move || drover_core::changes::run(&me.ctx, me.r, me.clock));
    }
}
