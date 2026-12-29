pub mod config;
pub mod crypto;
pub mod db;
pub mod model;
pub mod net_util;
pub mod policy;
pub mod security_kit;
pub mod tiering;
pub mod worker;

macro_rules! impl_from_err {
    ($err:ty => $ctor:path; $($src:ty),+ $(,)?) => {
        $(impl From<$src> for $err { fn from(e: $src) -> Self { $ctor(e.to_string()) } })+
    };
}
pub(crate) use impl_from_err;

macro_rules! def_err {
    (
        pub enum $name:ident {
            $($(#[$attr:meta])* $var:ident $( ( $($tup:tt)* ) )? $( { $($fld:tt)* } )?,)+
        }
        from_str: [$($src:ty),* $(,)?];
        to_app($e:ident): { $($arm:pat => $res:expr),+ $(,)? }
    ) => {
        #[derive(Debug, thiserror::Error)]
        pub enum $name { $($(#[$attr])* $var $( ( $($tup)* ) )? $( { $($fld)* } )?,)+ }
        $(impl From<$src> for $name { fn from(e: $src) -> Self { Self::Other(e.to_string()) } })*
        impl From<$name> for crate::model::AppError {
            fn from($e: $name) -> Self { match $e { $($arm => $res,)+ } }
        }
    };
}
pub(crate) use def_err;

#[macro_export]
macro_rules! impl_opaque_debug {
    ($ty:ty $(, $($field:ident),+ $(,)?)?) => {
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let mut s = f.debug_struct(stringify!($ty));
                $($(s.field(stringify!($field), &self.$field);)+)?
                s.finish_non_exhaustive()
            }
        }
    };
}

#[macro_export]
macro_rules! from_row {
    ($ty:path, $r:expr, $off:expr; $($f:ident),* $(; $($ef:ident : $ev:expr),* $(,)?)?) => {{
        let (_r, mut _i) = ($r, $off as usize);
        $(let $f = {
            let v = _r.try_get(_i).unwrap_or_else(|e| {
                panic!("from_row! {}::{} (col {}): {e}", stringify!($ty), stringify!($f), _i)
            });
            _i += 1;
            v
        };)*
        let _ = _i;
        $ty { $($f,)* $($($ef: $ev,)*)? }
    }};
}

macro_rules! dto {
    () => {};
    (@acc [yes] [$(#[$meta:meta])*] [$name:ident] [$($g:ident),*] [$($out:tt)*]) => {
        #[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
        $(#[$meta])* pub struct $name<$($g),*> { $($out)* }
    };
    (@acc [no] [$(#[$meta:meta])*] [$name:ident] [$($g:ident),*] [$($out:tt)*]) => {
        #[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq)]
        $(#[$meta])* pub struct $name<$($g),*> { $($out)* }
    };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => str, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "String::is_empty")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => opt, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "Option::is_none")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => vec, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "Vec::is_empty")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => def, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "crate::model::is_default")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => map, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => jmap, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "crate::model::is_empty_jmap")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => val, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "crate::model::is_empty_val")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => skip, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(skip_serializing, default)] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => b64, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "Vec::is_empty", with = "crate::model::serde_bytes_base64")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => methods, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(default, skip_serializing_if = "crate::model::ThemeLoginMethods::is_empty")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $f:ident : $t:ty => type_key, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* #[serde(rename = "type")] pub $f: $t,] $($r)*); };
    (@acc $d:tt $m:tt $n:tt $g:tt [$($o:tt)*] $(#[$fm:meta])* $f:ident : $t:ty, $($r:tt)*) => { crate::dto!(@acc $d $m $n $g [$($o)* $(#[$fm])* pub $f: $t,] $($r)*); };
    ($(#[$meta:meta])* @no_debug pub struct $name:ident $(<$($g:ident),+>)? { $($body:tt)* } $($rest:tt)*) => {
        crate::dto!(@acc [no] [$(#[$meta])*] [$name] [$($($g),+)?] [] $($body)*);
        crate::dto!($($rest)*);
    };
    ($(#[$meta:meta])* pub struct $name:ident $(<$($g:ident),+>)? { $($body:tt)* } $($rest:tt)*) => {
        crate::dto!(@acc [yes] [$(#[$meta])*] [$name] [$($($g),+)?] [] $($body)*);
        crate::dto!($($rest)*);
    };
}
pub(crate) use dto;
