//! Field dictionary of a lowered instruction (the Python dict of ints).

pub type I = i128;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct F {
    items: Vec<(&'static str, I)>,
}

impl F {
    pub fn new() -> F {
        F { items: Vec::with_capacity(10) }
    }
    pub fn with(mut self, k: &'static str, v: impl Into<I>) -> F {
        self.set(k, v);
        self
    }
    pub fn set(&mut self, k: &'static str, v: impl Into<I>) {
        let v = v.into();
        for it in self.items.iter_mut() {
            if it.0 == k {
                it.1 = v;
                return;
            }
        }
        self.items.push((k, v));
    }
    pub fn opt(&self, k: &str) -> Option<I> {
        self.items.iter().find(|it| it.0 == k).map(|it| it.1)
    }
    pub fn has(&self, k: &str) -> bool {
        self.opt(k).is_some()
    }
    pub fn get(&self, k: &str) -> I {
        match self.opt(k) {
            Some(v) => v,
            None => panic!("missing field {k}"),
        }
    }
    /// small field as u32 (registers, flags)
    pub fn u(&self, k: &str) -> u32 {
        self.get(k) as u32
    }
    pub fn t(&self, k: &str) -> u64 {
        self.get(k) as u64
    }
    pub fn iter(&self) -> impl Iterator<Item = &(&'static str, I)> {
        self.items.iter()
    }
}

#[macro_export]
macro_rules! fl {
    ($($k:ident : $v:expr),* $(,)?) => {{
        let mut f = $crate::fields::F::new();
        $( f.set(stringify!($k), $v as $crate::fields::I); )*
        f
    }};
}
