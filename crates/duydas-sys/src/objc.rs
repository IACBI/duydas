//! The Objective-C runtime: sending messages, owning objects, defining classes.
//!
//! [`methods!`], [`class_methods!`] and [`initializers!`] turn a table of selectors and types
//! into safe functions. Such a table must give each method the types the SDK's headers declare.

use std::ffi::{CStr, c_char, c_void};
use std::fmt::Debug;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicPtr, Ordering};

/// An object as the runtime passes it; may be null.
pub(crate) type RawId = *mut c_void;
/// A selector.
pub(crate) type RawSel = *mut c_void;
/// A class.
pub(crate) type RawClass = *mut c_void;
/// A boolean as the runtime passes it: `signed char` on Intel and `bool` on Apple silicon, which
/// are the same byte for 0 and 1.
pub(crate) type RawBool = i8;
/// A method's implementation, whatever its type.
type Imp = unsafe extern "C-unwind" fn();

// "C-unwind": an exception thrown into Rust code aborts instead of being undefined behavior.
#[link(name = "objc")]
unsafe extern "C-unwind" {
    fn objc_getClass(name: *const c_char) -> RawClass;
    fn objc_getProtocol(name: *const c_char) -> *mut c_void;
    fn objc_allocateClassPair(superclass: RawClass, name: *const c_char, extra: usize) -> RawClass;
    fn objc_registerClassPair(class: RawClass);
    fn class_addMethod(
        class: RawClass,
        sel: RawSel,
        imp: *const c_void,
        types: *const c_char,
    ) -> RawBool;
    fn class_addProtocol(class: RawClass, protocol: *mut c_void) -> RawBool;
    fn sel_registerName(name: *const c_char) -> RawSel;
    fn objc_retain(object: RawId) -> RawId;
    fn objc_release(object: RawId);
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_msgSend();
    /// On Intel, for methods that return a struct in memory.
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
}

/// An object this value owns a reference to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Id(NonNull<c_void>);

impl Id {
    /// Takes a reference of its own.
    ///
    /// # Safety
    /// `raw` is null or a live object.
    pub(crate) unsafe fn retain(raw: RawId) -> Option<Self> {
        let raw = NonNull::new(raw)?;
        // SAFETY: the caller passed a live object.
        unsafe { objc_retain(raw.as_ptr()) };
        Some(Self(raw))
    }

    /// Takes over a reference the caller owns.
    ///
    /// # Safety
    /// `raw` is null or a live object, with a reference nobody else will release.
    pub(crate) unsafe fn owned(raw: RawId) -> Option<Self> {
        NonNull::new(raw).map(Self)
    }

    pub(crate) fn as_ptr(&self) -> RawId {
        self.0.as_ptr()
    }
}

impl Clone for Id {
    fn clone(&self) -> Self {
        // SAFETY: the object is live: this value owns a reference.
        unsafe { objc_retain(self.0.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for Id {
    fn drop(&mut self) {
        // SAFETY: gives back the reference this value owns.
        unsafe { objc_release(self.0.as_ptr()) };
    }
}

/// A type that stands for an Objective-C class.
pub(crate) trait Object: Sized + Debug {
    const NAME: &'static CStr;
    fn from_id(id: Id) -> Self;
    fn id(&self) -> &Id;
}

/// Defines types for Objective-C classes.
macro_rules! classes {
    ($($name:ident = $class:literal;)*) => {$(
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub(super) struct $name(Id);

        impl Object for $name {
            const NAME: &'static std::ffi::CStr = $class;

            fn from_id(id: Id) -> Self {
                Self(id)
            }

            fn id(&self) -> &Id {
                &self.0
            }
        }
    )*};
}
pub(crate) use classes;

/// A class by its type, which must be one the process has: one of the system's, or one of this
/// backend's after it was registered.
pub(crate) fn class<T: Object>() -> RawClass {
    // SAFETY: a C string; the result is the class, or null if there is none.
    let class = unsafe { objc_getClass(T::NAME.as_ptr()) };
    assert!(!class.is_null(), "no class {:?}", T::NAME);
    class
}

/// A selector, looked up once.
pub(crate) struct Selector {
    name: &'static CStr,
    raw: AtomicPtr<c_void>,
}

impl Selector {
    pub(crate) const fn new(name: &'static CStr) -> Self {
        Self {
            name,
            raw: AtomicPtr::new(ptr::null_mut()),
        }
    }

    pub(crate) fn get(&self) -> RawSel {
        let mut raw = self.raw.load(Ordering::Relaxed);
        if raw.is_null() {
            // SAFETY: a C string; the same name always gives the same selector.
            raw = unsafe { sel_registerName(self.name.as_ptr()) };
            self.raw.store(raw, Ordering::Relaxed);
        }
        raw
    }
}

/// The selector of a name, as a C string literal.
macro_rules! sel {
    ($name:literal) => {{
        static SELECTOR: Selector = Selector::new($name);
        SELECTOR.get()
    }};
}
pub(crate) use sel;

/// A value that can go into a message.
pub(crate) trait ToObjc {
    type Raw;
    fn to_raw(&self) -> Self::Raw;
}

/// A value a message can return.
pub(crate) trait FromObjc {
    type Raw;
    /// # Safety
    /// `raw` came from a method that returns this type, without a reference for the caller.
    unsafe fn from_raw(raw: Self::Raw) -> Self;
}

/// Types that pass through messages as they are.
macro_rules! plain {
    ($($ty:ty),*) => {$(
        impl ToObjc for $ty {
            type Raw = $ty;
            fn to_raw(&self) -> $ty {
                *self
            }
        }

        impl FromObjc for $ty {
            type Raw = $ty;
            unsafe fn from_raw(raw: $ty) -> $ty {
                raw
            }
        }
    )*};
}
pub(crate) use plain;

plain!((), f32, f64, i16, u16, isize, usize, u64);

impl ToObjc for bool {
    type Raw = RawBool;
    fn to_raw(&self) -> RawBool {
        RawBool::from(*self)
    }
}

impl FromObjc for bool {
    type Raw = RawBool;
    unsafe fn from_raw(raw: RawBool) -> bool {
        raw != 0
    }
}

impl<T: Object> ToObjc for &T {
    type Raw = RawId;
    fn to_raw(&self) -> RawId {
        self.id().as_ptr()
    }
}

impl<T: Object> ToObjc for Option<&T> {
    type Raw = RawId;
    fn to_raw(&self) -> RawId {
        self.map_or(ptr::null_mut(), |object| object.id().as_ptr())
    }
}

impl<T: Object> FromObjc for Option<T> {
    type Raw = RawId;
    unsafe fn from_raw(raw: RawId) -> Self {
        // SAFETY: the caller got it from a method that returns such objects.
        unsafe { Id::retain(raw) }.map(T::from_id)
    }
}

/// For methods that never return null.
impl<T: Object> FromObjc for T {
    type Raw = RawId;
    unsafe fn from_raw(raw: RawId) -> Self {
        // SAFETY: the caller got it from a method that returns such objects.
        let object: Option<T> = unsafe { Option::from_raw(raw) };
        object.unwrap_or_else(|| panic!("null instead of {:?}", T::NAME))
    }
}

/// The runtime's function that sends messages returning `R`.
#[cfg_attr(
    not(target_arch = "x86_64"),
    allow(
        clippy::extra_unused_type_parameters,
        reason = "only Intel treats some types differently"
    )
)]
fn messenger<R>() -> Imp {
    #[cfg(target_arch = "x86_64")]
    if size_of::<R>() > 16 {
        return objc_msgSend_stret;
    }
    objc_msgSend
}

/// The arguments of a message, in a tuple.
pub(crate) trait Arguments {
    /// # Safety
    /// The receiver is a live object or class with a method for `sel` that takes exactly these
    /// arguments and returns `R`.
    unsafe fn send<R>(self, receiver: RawId, sel: RawSel) -> R;
}

macro_rules! arguments {
    ($($name:ident: $ty:ident),*) => {
        impl<$($ty),*> Arguments for ($($ty,)*) {
            unsafe fn send<R>(self, receiver: RawId, sel: RawSel) -> R {
                type Method<R, $($ty),*> =
                    unsafe extern "C-unwind" fn(RawId, RawSel, $($ty),*) -> R;
                let ($($name,)*) = self;
                // SAFETY: function pointers; the messenger takes what the method takes.
                let method = unsafe {
                    std::mem::transmute::<Imp, Method<R, $($ty),*>>(messenger::<R>())
                };
                // SAFETY: the caller promises the receiver has a method of this type.
                unsafe { method(receiver, sel, $($name),*) }
            }
        }
    };
}

arguments!();
arguments!(a: A);
arguments!(a: A, b: B);
arguments!(a: A, b: B, c: C);
arguments!(a: A, b: B, c: C, d: D);
arguments!(a: A, b: B, c: C, d: D, e: E, f: F, g: G, h: H, i: I);
arguments!(a: A, b: B, c: C, d: D, e: E, f: F, g: G, h: H, i: I, j: J);

/// Sends a message.
///
/// # Safety
/// As [`Arguments::send`], with `R::Raw`, and the object it returns, if any, is not the
/// caller's to release.
pub(crate) unsafe fn send<R: FromObjc>(receiver: RawId, sel: RawSel, args: impl Arguments) -> R {
    // SAFETY: the caller's promise.
    let raw = unsafe { args.send::<R::Raw>(receiver, sel) };
    // SAFETY: the method just returned it.
    unsafe { R::from_raw(raw) }
}

/// Instance methods of a class, as `rust_name = c"selector:"(argument: Type) -> Type;`.
macro_rules! methods {
    ($class:ident { $($name:ident = $sel:literal ($($arg:ident: $ty:ty),*) -> $ret:ty;)* }) => {
        impl $class {$(
            pub(super) fn $name(&self $(, $arg: $ty)*) -> $ret {
                // SAFETY: the receiver is live, and the table gives the method's own types.
                unsafe { send(self.id().as_ptr(), sel!($sel), ($($arg.to_raw(),)*)) }
            }
        )*}
    };
}
pub(crate) use methods;

/// Class methods, in the same form.
macro_rules! class_methods {
    ($class:ident { $($name:ident = $sel:literal ($($arg:ident: $ty:ty),*) -> $ret:ty;)* }) => {
        impl $class {$(
            #[allow(clippy::too_many_arguments, reason = "as many as the method takes")]
            pub(super) fn $name($($arg: $ty),*) -> $ret {
                // SAFETY: the class exists, and the table gives the method's own types.
                unsafe { send(class::<$class>(), sel!($sel), ($($arg.to_raw(),)*)) }
            }
        )*}
    };
}
pub(crate) use class_methods;

/// Initializers, in the same form.
macro_rules! initializers {
    ($class:ident { $($name:ident = $sel:literal ($($arg:ident: $ty:ty),*);)* }) => {
        impl $class {$(
            pub(super) fn $name($($arg: $ty),*) -> Self {
                // SAFETY: every class has `alloc`, which takes nothing and returns an object.
                let raw: RawId = unsafe { ().send(class::<$class>(), sel!(c"alloc")) };
                // SAFETY: the object is live and not initialized yet, and the table gives the
                // initializer's own types.
                let raw: RawId = unsafe { ($($arg.to_raw(),)*).send(raw, sel!($sel)) };
                // SAFETY: an initializer returns the reference `alloc` made.
                let id = unsafe { Id::owned(raw) };
                Self::from_id(id.unwrap_or_else(|| panic!("{:?}: no object", Self::NAME)))
            }
        )*}
    };
}
pub(crate) use initializers;

/// Whether an object has a method.
pub(crate) fn responds_to(object: &impl Object, sel: RawSel) -> bool {
    // SAFETY: every object has this method, which takes a selector and returns a boolean.
    unsafe { send(object.id().as_ptr(), sel!(c"respondsToSelector:"), (sel,)) }
}

/// Whether an object's class is `T` or inherits from it.
pub(crate) fn is_kind_of<T: Object>(object: &Id) -> bool {
    // SAFETY: every object has this method, which takes a class and returns a boolean.
    unsafe { send(object.as_ptr(), sel!(c"isKindOfClass:"), (class::<T>(),)) }
}

/// Keeps objects the system returns alive until it is dropped. Pools must be dropped in the
/// reverse order of their making: keep them in local variables.
pub(crate) struct Pool(*mut c_void);

impl Pool {
    pub(crate) fn new() -> Self {
        // SAFETY: no preconditions.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: the pool was pushed by `new` and is popped once.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

/// A class being defined.
pub(crate) struct ClassBuilder(RawClass);

impl ClassBuilder {
    /// Starts the class `T` names, under `S`, or `None` if it exists already.
    pub(crate) fn new<T: Object, S: Object>() -> Option<Self> {
        // SAFETY: a live class and a C string; the result is a new class or null.
        let class = unsafe { objc_allocateClassPair(class::<S>(), T::NAME.as_ptr(), 0) };
        (!class.is_null()).then_some(Self(class))
    }

    /// Adds a method.
    ///
    /// # Safety
    /// `imp` is an `extern "C"` function that takes the object and the selector, then what the
    /// system passes to this method, and returns what it expects; `types` encodes that.
    pub(crate) unsafe fn method(&self, sel: &'static CStr, imp: *const c_void, types: &CStr) {
        // SAFETY: a C string.
        let sel = unsafe { sel_registerName(sel.as_ptr()) };
        // SAFETY: the class is not registered yet; the caller vouches for the function.
        unsafe { class_addMethod(self.0, sel, imp, types.as_ptr()) };
    }

    /// Declares that the class conforms to a protocol.
    pub(crate) fn protocol(&self, name: &CStr) {
        // SAFETY: a C string; the result is the protocol, or null if the process has none.
        let protocol = unsafe { objc_getProtocol(name.as_ptr()) };
        if !protocol.is_null() {
            // SAFETY: the class is not registered yet, and the protocol is live.
            unsafe { class_addProtocol(self.0, protocol) };
        }
    }

    /// Makes the class ready for use.
    pub(crate) fn register(self) {
        // SAFETY: the class was allocated by `new` and is registered once.
        unsafe { objc_registerClassPair(self.0) };
    }
}
