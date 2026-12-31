use serde::{Deserialize, Serialize};

/// A type for each kind of index, so one can't be passed for another.
macro_rules! index_types {
    ($($name:ident)+) => {$(
        #[cfg_attr(test, derive(ts_rs::TS), ts(export))]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub struct $name(pub usize);

        impl $name {
            pub fn as_usize(self) -> usize {
                self.0
            }
        }
    )+};
}

index_types!(HandIdx ScaleIdx StackIdx);
