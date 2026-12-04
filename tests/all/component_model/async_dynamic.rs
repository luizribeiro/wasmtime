use std::any::{Any, TypeId};
use std::mem;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::oneshot;
use wasmtime::component::{
    Component, Destination, Func, FutureAny, FutureConsumer, FutureReader, Instance, Linker,
    Resource, ResourceType, Source, StreamAny, StreamConsumer, StreamProducer, StreamReader,
    StreamResult, Type, TypedFunc, Val, VecBuffer, WriteBuffer,
    types::{FutureType, StreamType},
};
use wasmtime::{Config, Engine, Result, Store, StoreContextMut};

#[test]
fn simple_type_conversions() -> Result<()> {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    let engine = Engine::new(&config)?;
    let mut store = Store::new(&engine, ());

    let f = FutureReader::new(&mut store, async { wasmtime::error::Ok(10_u32) })?;
    let f = f.try_into_future_any(&mut store).unwrap();
    assert!(f.clone().try_into_future_reader::<()>().is_err());
    assert!(f.clone().try_into_future_reader::<u64>().is_err());
    let f = f.try_into_future_reader::<u32>().unwrap();
    f.try_into_future_any(&mut store)
        .unwrap()
        .close(&mut store)?;

    let s = StreamReader::new(&mut store, vec![10_u32])?;
    let s = s.try_into_stream_any(&mut store).unwrap();
    assert!(s.ty().is_none());
    assert!(s.clone().try_into_stream_reader::<()>().is_err());
    assert!(s.clone().try_into_stream_reader::<u64>().is_err());
    let s = s.try_into_stream_reader::<u32>().unwrap();
    s.try_into_stream_any(&mut store)
        .unwrap()
        .close(&mut store)?;

    Ok(())
}

#[test]
#[cfg_attr(miri, ignore)]
fn simple_type_assertions() -> Result<()> {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    let engine = Engine::new(&config)?;
    let mut store = Store::new(&engine, ());

    let component = Component::new(
        &engine,
        r#"
        (component
            (type $f (future u32))
            (type $s (stream u32))
            (core func $mk-f (canon future.new $f))
            (core func $mk-s (canon stream.new $s))

            (core module $m
                (import "" "mk-f" (func $mk-f (result i64)))
                (import "" "mk-s" (func $mk-s (result i64)))

                (func (export "x") (param i32) (result i32) local.get 0)

                (func (export "mk-f") (result i32)
                    (i32.wrap_i64 (call $mk-f)))
                (func (export "mk-s") (result i32)
                    (i32.wrap_i64 (call $mk-s)))
            )
            (core instance $i (instantiate $m
                (with "" (instance
                    (export "mk-f" (func $mk-f))
                    (export "mk-s" (func $mk-s))
                ))
            ))
            (func (export "f") (param "f" $f) (result $f)
                (canon lift (core func $i "x")))
            (func (export "s") (param "s" $s) (result $s)
                (canon lift (core func $i "x")))
            (func (export "mk-f") (result $f)
                (canon lift (core func $i "mk-f")))
            (func (export "mk-s") (result $s)
                (canon lift (core func $i "mk-s")))
        )
        "#,
    )?;

    let instance = Linker::new(&engine).instantiate(&mut store, &component)?;

    let f_t_t =
        instance.get_typed_func::<(FutureReader<u32>,), (FutureReader<u32>,)>(&mut store, "f")?;
    let f_t_a = instance.get_typed_func::<(FutureReader<u32>,), (FutureAny,)>(&mut store, "f")?;
    let f_a_t = instance.get_typed_func::<(FutureAny,), (FutureReader<u32>,)>(&mut store, "f")?;
    let f_a_a = instance.get_typed_func::<(FutureAny,), (FutureAny,)>(&mut store, "f")?;

    let s_t_t =
        instance.get_typed_func::<(StreamReader<u32>,), (StreamReader<u32>,)>(&mut store, "s")?;
    let s_t_a = instance.get_typed_func::<(StreamReader<u32>,), (StreamAny,)>(&mut store, "s")?;
    let s_a_t = instance.get_typed_func::<(StreamAny,), (StreamReader<u32>,)>(&mut store, "s")?;
    let s_a_a = instance.get_typed_func::<(StreamAny,), (StreamAny,)>(&mut store, "s")?;

    let mk_f_t = instance.get_typed_func::<(), (FutureReader<u32>,)>(&mut store, "mk-f")?;
    let mk_f_a = instance.get_typed_func::<(), (FutureAny,)>(&mut store, "mk-f")?;
    let mk_s_t = instance.get_typed_func::<(), (StreamReader<u32>,)>(&mut store, "mk-s")?;
    let mk_s_a = instance.get_typed_func::<(), (StreamAny,)>(&mut store, "mk-s")?;

    assert!(instance.get_typed_func::<(), ()>(&mut store, "f").is_err());
    assert!(
        instance
            .get_typed_func::<(u32,), (FutureReader<u32>,)>(&mut store, "f")
            .is_err()
    );
    assert!(
        instance
            .get_typed_func::<(FutureReader<u32>,), (u32,)>(&mut store, "f")
            .is_err()
    );
    assert!(
        instance
            .get_typed_func::<(FutureReader<()>,), (FutureReader<u32>,)>(&mut store, "f")
            .is_err()
    );
    assert!(
        instance
            .get_typed_func::<(FutureReader<u64>,), (FutureReader<u32>,)>(&mut store, "f")
            .is_err()
    );

    assert!(instance.get_typed_func::<(), ()>(&mut store, "s").is_err());
    assert!(
        instance
            .get_typed_func::<(u32,), (StreamReader<u32>,)>(&mut store, "s")
            .is_err()
    );
    assert!(
        instance
            .get_typed_func::<(StreamReader<u32>,), (u32,)>(&mut store, "s")
            .is_err()
    );
    assert!(
        instance
            .get_typed_func::<(StreamReader<()>,), (StreamReader<u32>,)>(&mut store, "s")
            .is_err()
    );
    assert!(
        instance
            .get_typed_func::<(StreamReader<u64>,), (StreamReader<u32>,)>(&mut store, "s")
            .is_err()
    );

    let roundtrip = |store: &mut Store<()>, f: FutureReader<u32>| -> Result<()> {
        let (f,) = f_t_t.call(&mut *store, (f,))?;
        let (f,) = f_t_a.call(&mut *store, (f,))?;
        let (f,) = f_a_a.call(&mut *store, (f,))?;
        let (mut f,) = f_a_t.call(&mut *store, (f,))?;
        f.close(&mut *store)?;
        Ok(())
    };

    let f = FutureReader::new(&mut store, async { wasmtime::error::Ok(10_u32) })?;
    roundtrip(&mut store, f)?;

    let (f,) = mk_f_t.call(&mut store, ())?;
    roundtrip(&mut store, f)?;

    let (f,) = mk_f_a.call(&mut store, ())?;
    let f = f.try_into_future_reader::<u32>()?;
    roundtrip(&mut store, f)?;

    let roundtrip = |store: &mut Store<()>, s: StreamReader<u32>| -> Result<()> {
        let (s,) = s_t_t.call(&mut *store, (s,))?;
        let (s,) = s_t_a.call(&mut *store, (s,))?;
        let (s,) = s_a_a.call(&mut *store, (s,))?;
        let (mut s,) = s_a_t.call(&mut *store, (s,))?;
        s.close(&mut *store)?;
        Ok(())
    };

    let s = StreamReader::new(&mut store, vec![10_u32])?;
    roundtrip(&mut store, s)?;

    let (s,) = mk_s_t.call(&mut store, ())?;
    roundtrip(&mut store, s)?;

    let (s,) = mk_s_a.call(&mut store, ())?;
    assert_eq!(
        s.ty().and_then(|ty| ty.ty()),
        Some(wasmtime::component::Type::U32)
    );
    let s = s.try_into_stream_reader::<u32>()?;
    roundtrip(&mut store, s)?;

    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn stream_any_smoke() -> Result<()> {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    let engine = Engine::new(&config)?;
    let mut store = Store::new(&engine, ());
    let component = Component::new(
        &engine,
        r#"
(component
    (type $s (stream u8))

    (core module $libc (memory (export "mem") 1))
    (core instance $libc (instantiate $libc))

    (core module $m
        (import "" "stream.new" (func $stream.new (result i64)))
        (import "" "task.return" (func $task.return))
        (import "" "waitable-set.new" (func $waitable-set.new (result i32)))
        (import "" "waitable.join" (func $waitable.join (param i32 i32)))
        (import "" "waitable-set.wait" (func $waitable-set.wait (param i32 i32) (result i32)))
        (import "" "waitable-set.drop" (func $waitable-set.drop (param i32)))
        (import "" "mem" (memory 1))

        (global $w (mut i32) (i32.const 0))

        (func (export "mk") (result i32)
            (local $r i32) (local $tmp i64)
            (local.set $tmp (call $stream.new))
            (local.set $r (i32.wrap_i64 (local.get $tmp)))
            (global.set $w (i32.wrap_i64 (i64.shr_u (local.get $tmp) (i64.const 32))))
            local.get $r
        )

        (func (export "run") (result i32)
            (local $ws i32)
            (local.set $ws (call $waitable-set.new))
            (call $waitable.join (global.get $w) (local.get $ws))
            (call $waitable-set.wait (local.get $ws) (i32.const 0))
            i32.const 3 ;; EVENT_STREAM_WRITE
            i32.ne
            if unreachable end

            (if (i32.ne (i32.load (i32.const 0)) (global.get $w))
              (then unreachable))
            (if (i32.ne (i32.load (i32.const 4)) (i32.const 1)) ;; DROPPED | (0 << 4)
              (then unreachable))

            call $task.return

            i32.const 0 ;; CALLBACK_CODE_EXIT
        )

        (func (export "cb") (param i32 i32 i32) (result i32) unreachable)
    )
    (core func $stream.new (canon stream.new $s))
    (core func $task.return (canon task.return))
    (core func $waitable-set.new (canon waitable-set.new))
    (core func $waitable.join (canon waitable.join))
    (core func $waitable-set.wait (canon waitable-set.wait (memory (core memory $libc "mem"))))
    (core func $waitable-set.drop (canon waitable-set.drop))
    (core instance $i (instantiate $m
        (with "" (instance
            (export "stream.new" (func $stream.new))
            (export "task.return" (func $task.return))
            (export "waitable-set.new" (func $waitable-set.new))
            (export "waitable.join" (func $waitable.join))
            (export "waitable-set.wait" (func $waitable-set.wait))
            (export "waitable-set.drop" (func $waitable-set.drop))
            (export "mem" (memory $libc "mem"))
        ))
    ))
    (func (export "mk") (result (stream u8))
        (canon lift (core func $i "mk")))
    (func (export "run") async
        (canon lift (core func $i "run") async (callback (core func $i "cb"))))
)
        "#,
    )?;
    let instance = Linker::new(&engine).instantiate(&mut store, &component)?;
    let mk = instance.get_typed_func::<(), (StreamAny,)>(&mut store, "mk")?;
    let run = instance.get_typed_func::<(), ()>(&mut store, "run")?;
    store
        .run_concurrent(async |store| {
            let (mut stream,) = mk.call_concurrent(store, ()).await?;
            tokio::try_join! {
                async {
                    run.call_concurrent(store, ()).await?;
                    wasmtime::error::Ok(())
                },
                async {
                    store.with(|store| stream.close(store))?;
                    wasmtime::error::Ok(())
                }
            }?;
            wasmtime::error::Ok(())
        })
        .await??;
    Ok(())
}

const TAKE_FUTURES_AND_STREAMS: &str = r#"
(component
    (type $f (future u32))
    (type $s (stream u32))
    (core module $m
        (func (export "take1") (param i32))
        (func (export "take2") (param i32 i32)))
    (core instance $i (instantiate $m))
    (func (export "take1-f") (param "a" $f)
        (canon lift (core func $i "take1")))
    (func (export "take2-f") (param "a" $f) (param "b" $f)
        (canon lift (core func $i "take2")))
    (func (export "take1-s") (param "a" $s)
        (canon lift (core func $i "take1")))
    (func (export "take2-s") (param "a" $s) (param "b" $s)
        (canon lift (core func $i "take2")))
)
"#;

#[test]
#[cfg_attr(miri, ignore)]
fn future_and_stream_lowered_at_most_once() -> Result<()> {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    let engine = Engine::new(&config)?;
    let component = Component::new(&engine, TAKE_FUTURES_AND_STREAMS)?;
    let linker = Linker::new(&engine);
    let new_store = || Store::new(&engine, ());

    // Two clones of one `FutureAny` passed to the same call.
    {
        let mut store = new_store();
        let instance = linker.instantiate(&mut store, &component)?;
        let take2 = instance.get_typed_func::<(FutureAny, FutureAny), ()>(&mut store, "take2-f")?;
        let f = FutureReader::new(&mut store, async { wasmtime::error::Ok(7_u32) })?
            .try_into_future_any(&mut store)?;
        let mut g = f.clone();
        assert!(take2.call(&mut store, (f, g.clone())).is_err());
        assert!(g.close(&mut store).is_err());
    }

    // Two clones of one `StreamAny` passed to the same call.
    {
        let mut store = new_store();
        let instance = linker.instantiate(&mut store, &component)?;
        let take2 = instance.get_typed_func::<(StreamAny, StreamAny), ()>(&mut store, "take2-s")?;
        let s = StreamReader::new(&mut store, vec![7_u32])?.try_into_stream_any(&mut store)?;
        let mut t = s.clone();
        assert!(take2.call(&mut store, (s, t.clone())).is_err());
        assert!(t.close(&mut store).is_err());
    }

    // The same `Val::Future` lowered in two calls.
    {
        let mut store = new_store();
        let instance = linker.instantiate(&mut store, &component)?;
        let take1 = instance.get_func(&mut store, "take1-f").unwrap();
        let f = FutureReader::new(&mut store, async { wasmtime::error::Ok(7_u32) })?
            .try_into_future_any(&mut store)?;
        let f = Val::Future(f);
        take1.call(&mut store, &[f.clone()], &mut [])?;
        assert!(take1.call(&mut store, &[f.clone()], &mut []).is_err());
        let Val::Future(mut f) = f else {
            unreachable!()
        };
        assert!(f.close(&mut store).is_err());
    }

    // The same `Val::Stream` lowered in two calls.
    {
        let mut store = new_store();
        let instance = linker.instantiate(&mut store, &component)?;
        let take1 = instance.get_func(&mut store, "take1-s").unwrap();
        let s = StreamReader::new(&mut store, vec![7_u32])?.try_into_stream_any(&mut store)?;
        let s = Val::Stream(s);
        take1.call(&mut store, &[s.clone()], &mut [])?;
        assert!(take1.call(&mut store, &[s.clone()], &mut []).is_err());
        let Val::Stream(mut s) = s else {
            unreachable!()
        };
        assert!(s.close(&mut store).is_err());
    }

    // A `FutureReader` lowered twice by reference.
    {
        let mut store = new_store();
        let instance = linker.instantiate(&mut store, &component)?;
        let take1 = instance.get_typed_func::<(&FutureReader<u32>,), ()>(&mut store, "take1-f")?;
        let mut f = FutureReader::new(&mut store, async { wasmtime::error::Ok(7_u32) })?;
        take1.call(&mut store, (&f,))?;
        assert!(take1.call(&mut store, (&f,)).is_err());
        assert!(f.close(&mut store).is_err());
    }

    // A `StreamReader` lowered twice by reference.
    {
        let mut store = new_store();
        let instance = linker.instantiate(&mut store, &component)?;
        let take1 = instance.get_typed_func::<(&StreamReader<u32>,), ()>(&mut store, "take1-s")?;
        let mut s = StreamReader::new(&mut store, vec![7_u32])?;
        take1.call(&mut store, (&s,))?;
        assert!(take1.call(&mut store, (&s,)).is_err());
        assert!(s.close(&mut store).is_err());
    }

    // Closing clones more than once.
    {
        let mut store = new_store();
        let mut f = FutureReader::new(&mut store, async { wasmtime::error::Ok(7_u32) })?
            .try_into_future_any(&mut store)?;
        let mut g = f.clone();
        f.close(&mut store)?;
        assert!(g.close(&mut store).is_err());
        assert!(f.close(&mut store).is_err());
    }

    // A stale clone must not alias a new future which reuses the old one's
    // table slot.
    {
        let mut store = new_store();
        let instance = linker.instantiate(&mut store, &component)?;
        let take1 = instance.get_typed_func::<(&FutureAny,), ()>(&mut store, "take1-f")?;
        let f = FutureReader::new(&mut store, async { wasmtime::error::Ok(7_u32) })?
            .try_into_future_any(&mut store)?;
        f.clone().close(&mut store)?;
        let mut g = FutureReader::new(&mut store, async { wasmtime::error::Ok(8_u32) })?
            .try_into_future_any(&mut store)?;
        assert!(take1.call(&mut store, (&f,)).is_err());
        g.close(&mut store)?;
    }

    Ok(())
}

const ECHO_STRING_HANDLES: &str = r#"
(component
    (type $s (stream string))
    (type $f (future string))
    (core module $m
        (func (export "echo") (param i32) (result i32) local.get 0))
    (core instance $i (instantiate $m))
    (func (export "echo-s") (param "s" $s) (result $s)
        (canon lift (core func $i "echo")))
    (func (export "echo-f") (param "f" $f) (result $f)
        (canon lift (core func $i "echo")))
)
"#;

struct Collect<T = Val> {
    taken: Vec<T>,
    done: Option<oneshot::Sender<Vec<T>>>,
    read_one_first: bool,
}

impl<T> Collect<T> {
    fn new() -> (Self, oneshot::Receiver<Vec<T>>) {
        let (tx, rx) = oneshot::channel();
        let consumer = Collect {
            taken: Vec::new(),
            done: Some(tx),
            read_one_first: false,
        };
        (consumer, rx)
    }
}

impl Collect {
    fn vals() -> (Self, oneshot::Receiver<Vec<Val>>) {
        Self::new()
    }

    fn take(&mut self, mut store: StoreContextMut<()>, mut src: Source<'_, Val>) -> Result<()> {
        let mut remaining = src.remaining(&mut store)?;
        if self.read_one_first && remaining > 0 {
            let mut first = None;
            src.read_vals(&mut store, &mut first)?;
            self.taken
                .push(first.expect("the first item fits in an empty Option"));
            remaining -= 1;
            assert_eq!(src.remaining(&mut store)?, remaining);
        }
        let mut buf = Vec::with_capacity(remaining);
        let result = src.read_vals(&mut store, &mut buf);
        assert_eq!(src.remaining(store)?, remaining - buf.len());
        self.taken.extend(buf);
        result
    }
}

impl<T> Drop for Collect<T> {
    fn drop(&mut self) {
        let _ = self.done.take().unwrap().send(mem::take(&mut self.taken));
    }
}

impl StreamConsumer<()> for Collect {
    type Item = Val;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<()>,
        src: Source<'_, Val>,
        _finish: bool,
    ) -> Poll<Result<StreamResult>> {
        self.take(store, src)?;
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

impl StreamConsumer<()> for Collect<u32> {
    type Item = u32;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<()>,
        src: Source<'_, u32>,
        _finish: bool,
    ) -> Poll<Result<StreamResult>> {
        self.take(store, src)?;
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

impl Collect<u32> {
    fn take(&mut self, mut store: StoreContextMut<()>, mut src: Source<'_, u32>) -> Result<()> {
        self.taken.reserve(src.remaining(&mut store)?);
        src.read(store, &mut self.taken)
    }
}

impl FutureConsumer<()> for Collect {
    type Item = Val;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<()>,
        src: Source<'_, Val>,
        _finish: bool,
    ) -> Poll<Result<()>> {
        Poll::Ready(self.take(store, src))
    }
}

impl FutureConsumer<()> for Collect<u32> {
    type Item = u32;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<()>,
        src: Source<'_, u32>,
        _finish: bool,
    ) -> Poll<Result<()>> {
        Poll::Ready(self.take(store, src))
    }
}

async fn instantiate_echo() -> Result<(Store<()>, Instance)> {
    instantiate(ECHO_STRING_HANDLES).await
}

async fn instantiate(wat: &str) -> Result<(Store<()>, Instance)> {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    let engine = Engine::new(&config)?;
    let component = Component::new(&engine, wat)?;
    let mut store = Store::new(&engine, ());
    let mut linker = Linker::new(&engine);
    linker
        .root()
        .resource("r", ResourceType::host::<HostThing>(), |_, _| Ok(()))?;
    let instance = linker.instantiate_async(&mut store, &component).await?;
    Ok((store, instance))
}

/// Defines the core instance `$libc`, exporting the memory `mem` and a bump
/// allocator `realloc`, for the test components below.
const LIBC: &str = r#"(core module $libc
    (memory (export "mem") 1)
    (global $heap (mut i32) (i32.const 4096))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $ret i32)
      (local.set $ret
        (i32.and
          (i32.add (global.get $heap) (i32.sub (local.get 2) (i32.const 1)))
          (i32.sub (i32.const 0) (local.get 2))))
      (global.set $heap (i32.add (local.get $ret) (local.get 3)))
      (local.get $ret)))
  (core instance $libc (instantiate $libc))"#;

/// Returns a component whose `new` export creates a stream of type `$s`,
/// defined by `types` (e.g. `(type $s (stream u32))`), whose `write` export
/// writes the first `n` items encoded at address 100 by `data`, and whose
/// `close` export drops the writable end.
fn stream_writer(types: &str, data: &str) -> String {
    format!(
        r#"
(component
  {LIBC}
  {types}
  (core func $stream.new (canon stream.new $s))
  (core func $stream.write
    (canon stream.write $s async (memory (core memory $libc "mem"))))
  (core func $stream.drop-writable (canon stream.drop-writable $s))
  (core module $m
    (import "" "mem" (memory 1))
    (import "" "stream.new" (func $stream.new (result i64)))
    (import "" "stream.write"
      (func $stream.write (param i32 i32 i32) (result i32)))
    (import "" "stream.drop-writable" (func $stream.drop-writable (param i32)))

    (global $w (mut i32) (i32.const 0))
    {data}

    (func (export "new") (result i32)
      (local $rw i64)
      (local.set $rw (call $stream.new))
      (global.set $w (i32.wrap_i64 (i64.shr_u (local.get $rw) (i64.const 32))))
      (i32.wrap_i64 (local.get $rw)))
    (func (export "write") (param $n i32) (result i32)
      (call $stream.write (global.get $w) (i32.const 100) (local.get $n)))
    (func (export "close")
      (call $stream.drop-writable (global.get $w))))
  (core instance $i (instantiate $m (with "" (instance
    (export "mem" (memory $libc "mem"))
    (export "stream.new" (func $stream.new))
    (export "stream.write" (func $stream.write))
    (export "stream.drop-writable" (func $stream.drop-writable))))))
  (func (export "new") (result $s) (canon lift (core func $i "new")))
  (func (export "write") (param "n" u32) (result u32)
    (canon lift (core func $i "write")))
  (func (export "close") (canon lift (core func $i "close")))
)
"#
    )
}

struct StreamWriter {
    store: Store<()>,
    stream: StreamAny,
    write: TypedFunc<(u32,), (u32,)>,
    close: TypedFunc<(), ()>,
}

impl StreamWriter {
    async fn new(types: &str, data: &str) -> Result<Self> {
        let (store, instance) = instantiate(&stream_writer(types, data)).await?;
        Self::from_instance(store, instance).await
    }

    async fn from_instance(mut store: Store<()>, instance: Instance) -> Result<Self> {
        let new = instance.get_typed_func::<(), (StreamAny,)>(&mut store, "new")?;
        let write = instance.get_typed_func::<(u32,), (u32,)>(&mut store, "write")?;
        let close = instance.get_typed_func::<(), ()>(&mut store, "close")?;
        let (stream,) = new.call_async(&mut store, ()).await?;
        Ok(StreamWriter {
            store,
            stream,
            write,
            close,
        })
    }

    /// Pipes the stream into a `Val` consumer, has the guest write `n` items
    /// and close the stream, and returns the items with their owning store.
    async fn read_vals(mut self, n: u32) -> Result<(Store<()>, Vec<Val>)> {
        let (mut consumer, done) = Collect::vals();
        consumer.read_one_first = true;
        self.stream.pipe(&mut self.store, consumer)?;
        let (code,) = self.write.call_async(&mut self.store, (n,)).await?;
        assert_eq!(code, n << 4); // COMPLETED(n)
        self.close.call_async(&mut self.store, ()).await?;
        let vals = self.store.run_concurrent(async |_| done.await).await??;
        Ok((self.store, vals))
    }
}

fn record(fields: &[(&str, Val)]) -> Val {
    Val::Record(
        fields
            .iter()
            .map(|(name, val)| (name.to_string(), val.clone()))
            .collect(),
    )
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn guest_stream_read_as_vals() -> Result<()> {
    // Strings and lists below point at "abc" stored at address 200.
    let abc = r#"(data (i32.const 200) "abc")"#;
    let cases = [
        (
            "(type $s (stream u32))".to_string(),
            r#"(data (i32.const 100) "\01\00\00\00\02\00\00\00")"#.to_string(),
            vec![Val::U32(1), Val::U32(2)],
        ),
        (
            "(type $s (stream string))".to_string(),
            format!(
                r#"(data (i32.const 100) "\c8\00\00\00\02\00\00\00\ca\00\00\00\01\00\00\00") {abc}"#
            ),
            vec![Val::String("ab".into()), Val::String("c".into())],
        ),
        (
            r#"(type $r (record (field "a" u32) (field "b" string)))
               (export $r' "r" (type $r))
               (type $s (stream $r'))"#
                .to_string(),
            format!(r#"(data (i32.const 100) "\07\00\00\00\c8\00\00\00\03\00\00\00") {abc}"#),
            vec![record(&[
                ("a", Val::U32(7)),
                ("b", Val::String("abc".into())),
            ])],
        ),
        (
            "(type $s (stream (option u32)))".to_string(),
            r#"(data (i32.const 100) "\01\00\00\00\05\00\00\00\00\00\00\00\00\00\00\00")"#
                .to_string(),
            vec![Val::Option(Some(Box::new(Val::U32(5)))), Val::Option(None)],
        ),
        (
            "(type $s (stream (list u8)))".to_string(),
            format!(r#"(data (i32.const 100) "\c8\00\00\00\03\00\00\00") {abc}"#),
            vec![Val::List(vec![Val::U8(b'a'), Val::U8(b'b'), Val::U8(b'c')])],
        ),
    ];
    for (types, data, expected) in cases {
        let writer = StreamWriter::new(&types, &data).await?;
        assert!(writer.stream.ty().unwrap().ty().is_some());
        let n = u32::try_from(expected.len())?;
        let (_, vals) = writer.read_vals(n).await?;
        assert_eq!(vals, expected, "{types}");
    }
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn guest_stream_read_val_with_owned_resource() -> Result<()> {
    let wat = stream_writer(
        r#"
  (core module $dtor
    (global $dropped (mut i32) (i32.const 0))
    (func (export "drop") (param i32)
      (global.set $dropped (local.get 0)))
    (func (export "dropped") (result i32) (global.get $dropped)))
  (core instance $dtor (instantiate $dtor))
  (type $r (resource (rep i32) (dtor (core func $dtor "drop"))))
  (export $r' "resource" (type $r))
  (type $item (record (field "resource" (own $r'))))
  (export $item' "item" (type $item))
  (type $s (stream $item'))
  (core func $resource.new (canon resource.new $r'))
  (core module $seed
    (import "" "mem" (memory 1))
    (import "" "resource.new" (func $resource.new (param i32) (result i32)))
    (func (export "seed") (param $rep i32)
      (i32.store (i32.const 100) (call $resource.new (local.get $rep)))))
  (core instance $seed (instantiate $seed (with "" (instance
    (export "mem" (memory $libc "mem"))
    (export "resource.new" (func $resource.new))))))
  (func (export "seed") (param "rep" u32) (canon lift (core func $seed "seed")))
  (func (export "dropped") (result u32) (canon lift (core func $dtor "dropped")))
"#,
        "",
    );
    let (mut store, instance) = instantiate(&wat).await?;
    let seed = instance.get_typed_func::<(u32,), ()>(&mut store, "seed")?;
    let dropped = instance.get_typed_func::<(), (u32,)>(&mut store, "dropped")?;
    seed.call_async(&mut store, (42,)).await?;
    let writer = StreamWriter::from_instance(store, instance).await?;
    let (mut store, vals) = writer.read_vals(1).await?;
    let [Val::Record(fields)] = vals.as_slice() else {
        panic!("expected a record, got {vals:?}");
    };
    let [(name, Val::Resource(resource))] = fields.as_slice() else {
        panic!("expected an owned resource field, got {fields:?}");
    };
    assert_eq!(name, "resource");
    assert_eq!(
        Some(resource.ty()),
        instance.get_resource(&mut store, "resource")
    );
    resource.resource_drop_async(&mut store).await?;
    assert_eq!(dropped.call_async(&mut store, ()).await?, (42,));
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn guest_stream_read_vals_stops_at_invalid_item() -> Result<()> {
    // The second string is not valid UTF-8.
    let data = r#"(data (i32.const 100) "\c8\00\00\00\01\00\00\00\c9\00\00\00\01\00\00\00")
                  (data (i32.const 200) "a\ff")"#;
    let mut writer = StreamWriter::new("(type $s (stream string))", data).await?;
    let (consumer, done) = Collect::vals();
    writer.stream.pipe(&mut writer.store, consumer)?;
    assert!(
        writer
            .write
            .call_async(&mut writer.store, (2,))
            .await
            .is_err()
    );
    drop(writer.store);
    assert_eq!(done.await?, [Val::String("a".into())]);
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn payload_less_guest_stream_refuses_vals() -> Result<()> {
    let mut writer = StreamWriter::new("(type $s (stream))", "").await?;
    assert!(writer.stream.ty().unwrap().ty().is_none());
    let (consumer, _done) = Collect::vals();
    let err = writer
        .stream
        .clone()
        .pipe(&mut writer.store, consumer)
        .unwrap_err();
    assert!(err.to_string().contains("payload-less"), "{err:?}");
    writer.stream.close(&mut writer.store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn typed_host_stream_refuses_vals() -> Result<()> {
    let (mut store, instance) = instantiate_echo().await?;

    let mut stream =
        StreamReader::new(&mut store, vec!["a".to_string()])?.try_into_stream_any(&mut store)?;
    assert!(stream.ty().is_none());
    let (consumer, _done) = Collect::vals();
    let err = stream.clone().pipe(&mut store, consumer).unwrap_err();
    assert!(err.to_string().contains("both use `Val` items"), "{err:?}");
    stream.close(&mut store)?;

    // Still refused after passing through a guest, which gives it a
    // component model type.
    let echo =
        instance.get_typed_func::<(StreamReader<String>,), (StreamAny,)>(&mut store, "echo-s")?;
    let reader = StreamReader::new(&mut store, vec!["a".to_string()])?;
    let (mut stream,) = echo.call_async(&mut store, (reader,)).await?;
    assert!(stream.ty().is_some());
    let (consumer, _done) = Collect::vals();
    let err = stream.clone().pipe(&mut store, consumer).unwrap_err();
    assert!(err.to_string().contains("both use `Val` items"), "{err:?}");
    stream.close(&mut store)?;
    Ok(())
}

/// Returns a component whose async `forward` export takes a stream of type
/// `$s`, defined by `types`, and returns a new stream of the same type to
/// which it copies every item of the first, four at a time.
fn stream_forwarder(types: &str) -> String {
    format!(
        r#"
(component
  {types}
  {LIBC}
  (core func $stream.new (canon stream.new $s))
  (core func $stream.read
    (canon stream.read $s async (memory (core memory $libc "mem"))
      (realloc (core func $libc "realloc"))))
  (core func $stream.write
    (canon stream.write $s async (memory (core memory $libc "mem"))))
  (core func $stream.drop-readable (canon stream.drop-readable $s))
  (core func $stream.drop-writable (canon stream.drop-writable $s))
  (core func $task.return (canon task.return (result $s)))
  (core func $waitable-set.new (canon waitable-set.new))
  (core func $waitable.join (canon waitable.join))
  (core module $m
    (import "" "stream.new" (func $stream.new (result i64)))
    (import "" "stream.read" (func $stream.read (param i32 i32 i32) (result i32)))
    (import "" "stream.write" (func $stream.write (param i32 i32 i32) (result i32)))
    (import "" "stream.drop-readable" (func $stream.drop-readable (param i32)))
    (import "" "stream.drop-writable" (func $stream.drop-writable (param i32)))
    (import "" "task.return" (func $task.return (param i32)))
    (import "" "waitable-set.new" (func $waitable-set.new (result i32)))
    (import "" "waitable.join" (func $waitable.join (param i32 i32)))

    (global $in (mut i32) (i32.const 0))
    (global $out (mut i32) (i32.const 0))
    (global $ws (mut i32) (i32.const 0))
    ;; Whether `$in` has been dropped by its writer.
    (global $in-dropped (mut i32) (i32.const 0))

    ;; Waits for `$handle`, returning CALLBACK_CODE_WAIT for `$ws`.
    (func $wait (param $handle i32) (result i32)
      (call $waitable.join (local.get $handle) (global.get $ws))
      (i32.or (i32.const 2) (i32.shl (global.get $ws) (i32.const 4))))

    (func $read (result i32)
      (local $code i32)
      (local.set $code
        (call $stream.read (global.get $in) (i32.const 1024) (i32.const 4)))
      (if (i32.eq (local.get $code) (i32.const -1))
        (then (return (call $wait (global.get $in)))))
      (call $on-read (local.get $code)))

    ;; Writes what a read delivered, or finishes once `$in` is dropped.
    (func $on-read (param $code i32) (result i32)
      (local $n i32)
      (global.set $in-dropped (i32.eq (i32.and (local.get $code) (i32.const 0xf)) (i32.const 1)))
      (local.set $n (i32.shr_u (local.get $code) (i32.const 4)))
      (if (i32.eqz (local.get $n))
        (then (return (call $after-write))))
      (local.set $code
        (call $stream.write (global.get $out) (i32.const 1024) (local.get $n)))
      (if (i32.eq (local.get $code) (i32.const -1))
        (then (return (call $wait (global.get $out)))))
      (call $on-write (local.get $code)))

    (func $on-write (param $code i32) (result i32)
      ;; The host consumer takes everything, so anything else is a bug here.
      (if (i32.ne (i32.and (local.get $code) (i32.const 0xf)) (i32.const 0))
        (then unreachable))
      (call $after-write))

    (func $after-write (result i32)
      (if (i32.eqz (global.get $in-dropped))
        (then (return (call $read))))
      (call $stream.drop-readable (global.get $in))
      (call $stream.drop-writable (global.get $out))
      (i32.const 0)) ;; CALLBACK_CODE_EXIT

    (func (export "forward") (param $in i32) (result i32)
      (local $rw i64)
      (global.set $in (local.get $in))
      (local.set $rw (call $stream.new))
      (global.set $out (i32.wrap_i64 (i64.shr_u (local.get $rw) (i64.const 32))))
      (global.set $ws (call $waitable-set.new))
      (call $task.return (i32.wrap_i64 (local.get $rw)))
      (call $read))

    (func (export "cb") (param $event i32) (param $handle i32) (param $code i32) (result i32)
      (call $waitable.join (local.get $handle) (i32.const 0))
      (if (i32.eq (local.get $handle) (global.get $in))
        (then (return (call $on-read (local.get $code)))))
      (call $on-write (local.get $code))))
  (core instance $i (instantiate $m (with "" (instance
    (export "stream.new" (func $stream.new))
    (export "stream.read" (func $stream.read))
    (export "stream.write" (func $stream.write))
    (export "stream.drop-readable" (func $stream.drop-readable))
    (export "stream.drop-writable" (func $stream.drop-writable))
    (export "task.return" (func $task.return))
    (export "waitable-set.new" (func $waitable-set.new))
    (export "waitable.join" (func $waitable.join))))))
  (func (export "forward") async (param "s" $s) (result $s)
    (canon lift (core func $i "forward") async (callback (core func $i "cb"))))
)
"#
    )
}

/// A host resource type which `stream_forwarder` components may import as
/// `r`.
struct HostThing;

/// Instantiates `stream_forwarder(types)`, returning its store, the type of
/// stream it forwards, and its `forward` export.
async fn forwarder(
    types: &str,
) -> Result<(Store<()>, StreamType, TypedFunc<(StreamAny,), (StreamAny,)>)> {
    let (mut store, instance) = instantiate(&stream_forwarder(types)).await?;
    let func = instance.get_func(&mut store, "forward").unwrap();
    let ty = func.ty(&store).params().next().unwrap().1;
    let Type::Stream(ty) = ty else { unreachable!() };
    let forward = func.typed::<(StreamAny,), (StreamAny,)>(&store)?;
    Ok((store, ty, forward))
}

/// Writes `items` to a new `Val` stream of type `ty`, passes it to `forward`,
/// and reads what comes back as `Val`s.
async fn forward_vals(
    store: &mut Store<()>,
    ty: StreamType,
    forward: &TypedFunc<(StreamAny,), (StreamAny,)>,
    items: Vec<Val>,
) -> Result<Vec<Val>> {
    let stream = StreamAny::new(&mut *store, ty, items)?;
    let (stream,) = forward.call_async(&mut *store, (stream,)).await?;
    let (consumer, done) = Collect::vals();
    stream.pipe(&mut *store, consumer)?;
    Ok(store.run_concurrent(async |_| done.await).await??)
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_round_trips_through_guest() -> Result<()> {
    let string = |s: &str| Val::String(s.into());
    let cases = [
        ("(type $s (stream u32))", (1..=6).map(Val::U32).collect()),
        (
            "(type $s (stream string))",
            vec![
                string("a"),
                string(""),
                string("long enough to need realloc"),
            ],
        ),
        (
            r#"(type $r (record (field "a" u32) (field "b" string)))
               (export $r' "r" (type $r))
               (type $s (stream $r'))"#,
            vec![
                record(&[("a", Val::U32(1)), ("b", string("x"))]),
                record(&[("a", Val::U32(2)), ("b", string("yz"))]),
            ],
        ),
        (
            "(type $s (stream (option string)))",
            vec![Val::Option(Some(Box::new(string("x")))), Val::Option(None)],
        ),
        (
            r#"(type $v (variant (case "a" u8) (case "b" string) (case "c")))
               (export $v' "v" (type $v))
               (type $s (stream $v'))"#,
            vec![
                Val::Variant("b".into(), Some(Box::new(string("x")))),
                Val::Variant("a".into(), Some(Box::new(Val::U8(3)))),
                Val::Variant("c".into(), None),
            ],
        ),
        (
            "(type $s (stream (list u16)))",
            vec![Val::List(vec![Val::U16(1), Val::U16(2)]), Val::List(vec![])],
        ),
    ];
    for (types, items) in cases {
        let (mut store, ty, forward) = forwarder(types).await?;
        assert_eq!(
            forward_vals(&mut store, ty, &forward, items.clone()).await?,
            items,
            "{types}"
        );
    }
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_moves_resources_through_guest() -> Result<()> {
    let (mut store, ty, forward) = forwarder(
        r#"(import "r" (type $r (sub resource)))
           (type $item (record (field "resource" (own $r))))
           (export $item' "item" (type $item))
           (type $s (stream $item'))"#,
    )
    .await?;
    let items = [7, 8]
        .into_iter()
        .map(|rep| {
            let r = Resource::<HostThing>::new_own(rep).try_into_resource_any(&mut store)?;
            Ok(record(&[("resource", Val::Resource(r))]))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut reps = Vec::new();
    for item in forward_vals(&mut store, ty, &forward, items).await? {
        let Val::Record(fields) = item else {
            panic!("expected a record, found {item:?}")
        };
        let [(name, Val::Resource(r))] = fields.as_slice() else {
            panic!("expected an owned resource field, found {fields:?}")
        };
        assert_eq!(name, "resource");
        reps.push(r.try_into_resource::<HostThing>(&mut store)?.rep());
    }
    assert_eq!(reps, [7, 8]);
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_items_are_typechecked_when_lowered() -> Result<()> {
    let (mut store, ty, forward) = forwarder("(type $s (stream u32))").await?;
    let items = vec![Val::U32(1), Val::String("not a u32".into())];
    let err = forward_vals(&mut store, ty, &forward, items)
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("type mismatch: expected u32, found string"),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_declared_payload_must_match_guest() -> Result<()> {
    let (_, ty, _) = forwarder("(type $s (stream u32))").await?;
    let (mut store, instance) = instantiate_echo().await?;
    let echo = instance.get_typed_func::<(StreamAny,), (StreamAny,)>(&mut store, "echo-s")?;
    let mut stream = StreamAny::new(&mut store, ty, vec![Val::U32(1)])?;
    let err = echo
        .call_async(&mut store, (stream.clone(),))
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("stream payload types differ"),
        "{err:?}"
    );
    stream.close(&mut store)?;
    Ok(())
}

async fn nominal_resource_echoes(kind: &str) -> Result<(Store<()>, Func, Func)> {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    let engine = Engine::new(&config)?;
    let component = Component::new(
        &engine,
        format!(
            r#"
(component
  (type $r (resource (rep i32)))
  (export $r' "r" (type $r))
  (type $value ({kind} (own $r')))
  (core module $m (func (export "echo") (param i32) (result i32) local.get 0))
  (core instance $i (instantiate $m))
  (func (export "echo") (param "value" $value) (result $value)
    (canon lift (core func $i "echo")))
)
"#,
        ),
    )?;
    let mut store = Store::new(&engine, ());
    let linker = Linker::new(&engine);
    let a = linker.instantiate_async(&mut store, &component).await?;
    let b = linker.instantiate_async(&mut store, &component).await?;
    let a = a.get_func(&mut store, "echo").unwrap();
    let b = b.get_func(&mut store, "echo").unwrap();
    Ok((store, a, b))
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_declared_resource_type_must_match_guest() -> Result<()> {
    let (mut store, a, b) = nominal_resource_echoes("stream").await?;
    let Type::Stream(ty) = a.ty(&store).params().next().unwrap().1 else {
        unreachable!()
    };
    let a = a.typed::<(StreamAny,), (StreamAny,)>(&store)?;
    let b = b.typed::<(StreamAny,), (StreamAny,)>(&store)?;
    let stream = StreamAny::new(&mut store, ty, Vec::<Val>::new())?;
    let (mut stream,) = a.call_async(&mut store, (stream,)).await?;
    let err = b
        .call_async(&mut store, (stream.clone(),))
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("stream payload types differ"),
        "{err:?}"
    );
    stream.close(&mut store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_read_host_to_host() -> Result<()> {
    let (mut store, ty, _) = forwarder("(type $s (stream string))").await?;
    let items = vec![Val::String("a".into()), Val::U32(7)];
    let stream = StreamAny::new(&mut store, ty.clone(), items.clone())?;
    assert_eq!(stream.ty().as_ref(), Some(&ty));
    let stream = stream
        .try_into_stream_reader::<String>()?
        .try_into_stream_any(&mut store)?;
    assert_eq!(stream.ty(), Some(ty));
    let (consumer, done) = Collect::vals();
    stream.pipe(&mut store, consumer)?;
    assert_eq!(store.run_concurrent(async |_| done.await).await??, items);
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_refuses_typed_consumer() -> Result<()> {
    let (mut store, ty, _) = forwarder("(type $s (stream u32))").await?;
    let mut stream = StreamAny::new(&mut store, ty, vec![Val::U32(1)])?;
    let reader = stream.clone().try_into_stream_reader::<u32>()?;
    let err = reader
        .pipe(&mut store, Collect::<u32>::new().0)
        .unwrap_err();
    assert!(err.to_string().contains("both use `Val` items"), "{err:?}");
    stream.close(&mut store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn payload_less_val_stream_refused() -> Result<()> {
    let (mut store, ty, _) = forwarder("(type $s (stream))").await?;
    let err = StreamAny::new(&mut store, ty, Vec::<Val>::new()).unwrap_err();
    assert!(err.to_string().contains("payload-less"), "{err:?}");
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_stream_lowering_failure_keeps_moved_resources_moved() -> Result<()> {
    let (mut store, ty, forward) = forwarder(
        r#"(import "r" (type $r (sub resource)))
           (type $s (stream (own $r)))"#,
    )
    .await?;
    let sent = Resource::<HostThing>::new_own(7).try_into_resource_any(&mut store)?;
    let kept = Resource::<HostThing>::new_own(8).try_into_resource_any(&mut store)?;
    let items = vec![
        Val::Resource(sent),
        Val::String("not a resource".into()),
        Val::Resource(kept),
    ];
    assert!(forward_vals(&mut store, ty, &forward, items).await.is_err());

    // The first item was moved into the guest before the second failed.
    assert!(sent.try_into_resource::<HostThing>(&mut store).is_err());
    assert_eq!(kept.try_into_resource::<HostThing>(&mut store)?.rep(), 8);
    Ok(())
}

async fn read_future_type(types: &str) -> Result<(Store<()>, FutureType)> {
    let (mut store, instance) = instantiate(&future_writer(types, "")).await?;
    let new = instance.get_func(&mut store, "new").unwrap();
    let Type::Future(ty) = new.ty(&store).results().next().unwrap() else {
        unreachable!()
    };
    Ok((store, ty))
}

async fn forward_future_val(
    store: &mut Store<()>,
    instance: Instance,
    output: FutureAny,
    value: Val,
) -> Result<Vec<Val>> {
    let producer = async { wasmtime::error::Ok(value) };
    let input = FutureAny::new(&mut *store, output.ty().unwrap(), producer)?;
    let (consumer, done) = Collect::vals();
    output.pipe(&mut *store, consumer)?;
    let forward = instance.get_typed_func::<(FutureAny,), ()>(&mut *store, "forward")?;
    forward.call_async(&mut *store, (input,)).await?;
    Ok(store.run_concurrent(async |_| done.await).await??)
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_future_round_trips_through_guest() -> Result<()> {
    let cases = [
        ("(type $f (future u32))", Val::U32(7)),
        (
            "(type $f (future string))",
            Val::String("long enough to need realloc".into()),
        ),
        (
            r#"(type $r (record (field "a" u32) (field "b" string)))
               (export $r' "r" (type $r))
               (type $f (future $r'))"#,
            record(&[("a", Val::U32(1)), ("b", Val::String("x".into()))]),
        ),
        (
            "(type $f (future (list u16)))",
            Val::List(vec![Val::U16(1), Val::U16(2)]),
        ),
    ];
    for (types, value) in cases {
        let (mut store, instance, output) = guest_future(types, "").await?;
        assert_eq!(
            forward_future_val(&mut store, instance, output, value.clone()).await?,
            [value],
            "{types}"
        );
    }
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_future_moves_resource_through_guest() -> Result<()> {
    let (mut store, instance, output) = guest_future(
        r#"(import "r" (type $r (sub resource)))
           (type $f (future (own $r)))"#,
        "",
    )
    .await?;
    let r = Resource::<HostThing>::new_own(7).try_into_resource_any(&mut store)?;
    let values = forward_future_val(&mut store, instance, output, Val::Resource(r)).await?;
    let [Val::Resource(r)] = values[..] else {
        panic!("expected one resource, found {values:?}")
    };
    assert_eq!(r.try_into_resource::<HostThing>(&mut store)?.rep(), 7);
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_future_value_is_typechecked_when_lowered() -> Result<()> {
    let (mut store, instance, output) = guest_future("(type $f (future u32))", "").await?;
    let value = Val::String("not a u32".into());
    let err = forward_future_val(&mut store, instance, output, value)
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("type mismatch: expected u32, found string"),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_future_declared_payload_must_match_guest() -> Result<()> {
    let (_, ty) = read_future_type("(type $f (future u32))").await?;
    let (mut store, instance) = instantiate_echo().await?;
    let echo = instance.get_typed_func::<(FutureAny,), (FutureAny,)>(&mut store, "echo-f")?;
    let mut future = FutureAny::new(&mut store, ty, async { wasmtime::error::Ok(Val::U32(1)) })?;
    let err = echo
        .call_async(&mut store, (future.clone(),))
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("future payload types differ"),
        "{err:?}"
    );
    future.close(&mut store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_future_declared_resource_type_must_match_guest() -> Result<()> {
    let (mut store, a, b) = nominal_resource_echoes("future").await?;
    let Type::Future(ty) = a.ty(&store).params().next().unwrap().1 else {
        unreachable!()
    };
    let a = a.typed::<(FutureAny,), (FutureAny,)>(&store)?;
    let b = b.typed::<(FutureAny,), (FutureAny,)>(&store)?;
    let future = FutureAny::new(&mut store, ty, std::future::pending::<Result<Val>>())?;
    let (mut future,) = a.call_async(&mut store, (future,)).await?;
    let err = b
        .call_async(&mut store, (future.clone(),))
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("future payload types differ"),
        "{err:?}"
    );
    future.close(&mut store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_future_read_host_to_host() -> Result<()> {
    let (mut store, ty) = read_future_type("(type $f (future string))").await?;
    let value = Val::U32(7);
    let future = FutureAny::new(&mut store, ty.clone(), {
        let value = value.clone();
        async { wasmtime::error::Ok(value) }
    })?;
    let reader = future.try_into_future_reader::<String>()?;
    let future = reader.try_into_future_any(&mut store)?;
    assert_eq!(future.ty(), Some(ty));
    let (consumer, done) = Collect::vals();
    future.pipe(&mut store, consumer)?;
    assert_eq!(store.run_concurrent(async |_| done.await).await??, [value]);
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_future_and_typed_end_refuse_each_other() -> Result<()> {
    let (mut store, ty) = read_future_type("(type $f (future u32))").await?;

    let mut future = FutureAny::new(&mut store, ty, async { wasmtime::error::Ok(Val::U32(1)) })?;
    let reader = future.clone().try_into_future_reader::<u32>()?;
    let err = reader
        .pipe(&mut store, Collect::<u32>::new().0)
        .unwrap_err();
    assert!(err.to_string().contains("both use `Val` items"), "{err:?}");
    future.close(&mut store)?;

    let mut future = FutureReader::new(&mut store, async { wasmtime::error::Ok(1_u32) })?
        .try_into_future_any(&mut store)?;
    assert!(future.ty().is_none());
    let err = future
        .clone()
        .pipe(&mut store, Collect::vals().0)
        .unwrap_err();
    assert!(err.to_string().contains("both use `Val` items"), "{err:?}");
    future.close(&mut store)?;

    // Still refused after passing through a guest, which gives it a
    // component model type.
    let (mut store, instance) = instantiate_echo().await?;
    let echo =
        instance.get_typed_func::<(FutureReader<String>,), (FutureAny,)>(&mut store, "echo-f")?;
    let reader = FutureReader::new(&mut store, async { wasmtime::error::Ok("a".to_string()) })?;
    let (mut future,) = echo.call_async(&mut store, (reader,)).await?;
    assert!(future.ty().is_some());
    let err = future
        .clone()
        .pipe(&mut store, Collect::vals().0)
        .unwrap_err();
    assert!(err.to_string().contains("both use `Val` items"), "{err:?}");
    future.close(&mut store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn payload_less_val_future_refused() -> Result<()> {
    let (mut store, ty) = read_future_type("(type $f (future))").await?;
    let err = FutureAny::new(&mut store, ty, async {
        wasmtime::error::Ok(Val::Bool(true))
    })
    .unwrap_err();
    assert!(err.to_string().contains("payload-less"), "{err:?}");
    Ok(())
}

/// Returns a component whose `new` export creates a future of type `$f`,
/// defined by `types`, whose `write` export writes the value encoded at
/// address 100 by `data`. Its `forward` export instead takes the value from
/// another future of type `$f` and writes it to the same output.
fn future_writer(types: &str, data: &str) -> String {
    format!(
        r#"
(component
  {types}
  {LIBC}
  (core func $future.new (canon future.new $f))
  (core func $future.read
    (canon future.read $f async (memory (core memory $libc "mem"))
      (realloc (core func $libc "realloc"))))
  (core func $future.write
    (canon future.write $f async (memory (core memory $libc "mem"))))
  (core func $future.drop-readable (canon future.drop-readable $f))
  (core func $future.drop-writable (canon future.drop-writable $f))
  (core func $task.return (canon task.return))
  (core func $waitable-set.new (canon waitable-set.new))
  (core func $waitable-set.drop (canon waitable-set.drop))
  (core func $waitable.join (canon waitable.join))
  (core module $m
    (import "" "mem" (memory 1))
    (import "" "future.new" (func $future.new (result i64)))
    (import "" "future.read" (func $future.read (param i32 i32) (result i32)))
    (import "" "future.write" (func $future.write (param i32 i32) (result i32)))
    (import "" "future.drop-readable" (func $future.drop-readable (param i32)))
    (import "" "future.drop-writable" (func $future.drop-writable (param i32)))
    (import "" "task.return" (func $task.return))
    (import "" "waitable-set.new" (func $waitable-set.new (result i32)))
    (import "" "waitable-set.drop" (func $waitable-set.drop (param i32)))
    (import "" "waitable.join" (func $waitable.join (param i32 i32)))

    (global $in (mut i32) (i32.const 0))
    (global $w (mut i32) (i32.const 0))
    (global $ws (mut i32) (i32.const 0))
    {data}

    (func (export "new") (result i32)
      (local $rw i64)
      (local.set $rw (call $future.new))
      (global.set $w (i32.wrap_i64 (i64.shr_u (local.get $rw) (i64.const 32))))
      (i32.wrap_i64 (local.get $rw)))
    (func $write (export "write") (result i32)
      (call $future.write (global.get $w) (i32.const 100)))
    (func $close (export "close")
      (call $future.drop-writable (global.get $w)))

    (func $wait (param $handle i32) (result i32)
      (call $waitable.join (local.get $handle) (global.get $ws))
      (i32.or (i32.const 2) (i32.shl (global.get $ws) (i32.const 4))))
    (func $on-write (param $code i32) (result i32)
      (if (i32.eq (local.get $code) (i32.const -1)) ;; BLOCKED
        (then (return (call $wait (global.get $w)))))
      (if (local.get $code) (then unreachable))
      (call $close)
      (call $waitable-set.drop (global.get $ws))
      (call $task.return)
      (i32.const 0)) ;; CALLBACK_CODE_EXIT
    (func $on-read (param $code i32) (result i32)
      (if (i32.eq (local.get $code) (i32.const -1)) ;; BLOCKED
        (then (return (call $wait (global.get $in)))))
      (if (local.get $code) (then unreachable))
      (call $future.drop-readable (global.get $in))
      (call $on-write (call $write)))
    (func (export "forward") (param $input i32) (result i32)
      (global.set $in (local.get $input))
      (global.set $ws (call $waitable-set.new))
      (call $on-read (call $future.read (local.get $input) (i32.const 100))))
    (func (export "cb") (param $event i32) (param $handle i32) (param $code i32) (result i32)
      (call $waitable.join (local.get $handle) (i32.const 0))
      (if (i32.eq (local.get $handle) (global.get $in))
        (then (return (call $on-read (local.get $code)))))
      (call $on-write (local.get $code))))
  (core instance $i (instantiate $m (with "" (instance
    (export "mem" (memory $libc "mem"))
    (export "future.new" (func $future.new))
    (export "future.read" (func $future.read))
    (export "future.write" (func $future.write))
    (export "future.drop-readable" (func $future.drop-readable))
    (export "future.drop-writable" (func $future.drop-writable))
    (export "task.return" (func $task.return))
    (export "waitable-set.new" (func $waitable-set.new))
    (export "waitable-set.drop" (func $waitable-set.drop))
    (export "waitable.join" (func $waitable.join))))))
  (func (export "new") (result $f) (canon lift (core func $i "new")))
  (func (export "write") (result u32) (canon lift (core func $i "write")))
  (func (export "close") (canon lift (core func $i "close")))
  (func (export "forward") async (param "input" $f)
    (canon lift (core func $i "forward") async (callback (core func $i "cb"))))
)
"#
    )
}

async fn guest_future(types: &str, data: &str) -> Result<(Store<()>, Instance, FutureAny)> {
    let (mut store, instance) = instantiate(&future_writer(types, data)).await?;
    let new = instance.get_typed_func::<(), (FutureAny,)>(&mut store, "new")?;
    let (future,) = new.call_async(&mut store, ()).await?;
    Ok((store, instance, future))
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn guest_future_read_as_val() -> Result<()> {
    let cases = [
        (
            "(type $f (future u32))",
            r#"(data (i32.const 100) "\07\00\00\00")"#,
            Val::U32(7),
        ),
        (
            "(type $f (future string))",
            r#"(data (i32.const 100) "\c8\00\00\00\02\00\00\00")
               (data (i32.const 200) "ab")"#,
            Val::String("ab".into()),
        ),
    ];
    for (types, data, expected) in cases {
        let (mut store, instance, future) = guest_future(types, data).await?;
        assert!(future.ty().unwrap().ty().is_some());
        let (consumer, done) = Collect::vals();
        future.pipe(&mut store, consumer)?;
        let write = instance.get_typed_func::<(), (u32,)>(&mut store, "write")?;
        assert_eq!(write.call_async(&mut store, ()).await?, (0,)); // COMPLETED
        instance
            .get_typed_func::<(), ()>(&mut store, "close")?
            .call_async(&mut store, ())
            .await?;
        assert_eq!(
            store.run_concurrent(async |_| done.await).await??,
            [expected],
            "{types}"
        );
    }
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn payload_less_guest_future_refuses_val() -> Result<()> {
    let (mut store, _, mut future) = guest_future("(type $f (future))", "").await?;
    assert!(future.ty().unwrap().ty().is_none());
    let err = future
        .clone()
        .pipe(&mut store, Collect::vals().0)
        .unwrap_err();
    assert!(err.to_string().contains("payload-less"), "{err:?}");
    future.close(&mut store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn unresolved_val_future_can_be_closed() -> Result<()> {
    let (mut store, ty) = read_future_type("(type $f (future u32))").await?;
    let (producer, mut dropped) = oneshot::channel::<()>();
    let mut future = FutureAny::new(&mut store, ty, async move {
        let _producer = producer;
        std::future::pending::<Result<Val>>().await
    })?;
    future.close(&mut store)?;
    assert!(matches!(
        dropped.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    Ok(())
}

/// A producer which can be recovered when it has no undelivered buffer.
struct Tagged<T = Val>(u32, Vec<T>);

impl<T: Unpin + Send + Sync + 'static> StreamProducer<()> for Tagged<T> {
    type Item = T;
    type Buffer = VecBuffer<T>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _store: StoreContextMut<'a, ()>,
        mut dst: Destination<'a, T, Self::Buffer>,
        _finish: bool,
    ) -> Poll<Result<StreamResult>> {
        dst.set_buffer(mem::take(&mut self.get_mut().1).into());
        Poll::Ready(Ok(StreamResult::Dropped))
    }

    fn try_into(
        me: Pin<Box<Self>>,
        buffer: Self::Buffer,
        ty: TypeId,
    ) -> Result<Box<dyn Any>, (Pin<Box<Self>>, Self::Buffer)> {
        if ty == TypeId::of::<Self>() && buffer.remaining().is_empty() {
            let me: Box<Self> = Pin::into_inner(me);
            Ok(me)
        } else {
            Err((me, buffer))
        }
    }
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn val_streams_returned_by_guest_recover_their_producers() -> Result<()> {
    let (mut store, instance) = instantiate_echo().await?;
    let echo = instance.get_func(&mut store, "echo-s").unwrap();
    let Type::Stream(ty) = echo.ty(&store).params().next().unwrap().1 else {
        unreachable!()
    };
    let echo = echo.typed::<(StreamAny,), (StreamAny,)>(&store)?;
    let a = StreamAny::new(&mut store, ty.clone(), Tagged(1, Vec::new()))?;
    let b = StreamAny::new(&mut store, ty, Tagged(2, Vec::new()))?;

    // Streams of the same type come back in a different order, as new
    // `StreamAny`s, and are still told apart.
    let (b,) = echo.call_async(&mut store, (b,)).await?;
    let (a,) = echo.call_async(&mut store, (a,)).await?;

    let a = match a.try_into_producer::<String>(&mut store) {
        Ok(_) => panic!("`Tagged` does not convert into `String`"),
        Err(a) => a,
    };
    let mut alias = b.clone();
    assert_eq!(b.try_into_producer::<Tagged>(&mut store).ok().unwrap().0, 2);
    assert!(alias.close(&mut store).is_err());
    assert_eq!(a.try_into_producer::<Tagged>(&mut store).ok().unwrap().0, 1);
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn guest_stream_cannot_be_converted_into_a_producer() -> Result<()> {
    let mut writer = StreamWriter::new("(type $s (stream u32))", "").await?;
    let mut stream = match writer.stream.try_into_producer::<Tagged>(&mut writer.store) {
        Ok(_) => panic!("a guest stream has no host producer"),
        Err(stream) => stream,
    };
    stream.close(&mut writer.store)?;
    Ok(())
}

#[tokio::test]
#[cfg_attr(miri, ignore)]
async fn stream_any_failed_recovery_preserves_pending_buffer() -> Result<()> {
    let (mut store, _) = instantiate_echo().await?;
    let component = Component::new(
        store.engine(),
        r#"
        (component
            (type $s (stream u32))
            (core module $libc (memory (export "mem") 1))
            (core instance $libc (instantiate $libc))
            (core func $read (canon stream.read $s async (memory (core memory $libc "mem"))))
            (core module $m
                (import "" "read" (func $read (param i32 i32 i32) (result i32)))
                (func (export "read-one") (param i32) (result i32)
                    (if (i32.ne (call $read (local.get 0) (i32.const 0) (i32.const 1))
                                (i32.const 16)) (then unreachable))
                    (local.get 0)))
            (core instance $i (instantiate $m
                (with "" (instance (export "read" (func $read))))))
            (func (export "read-one") (param "s" $s) (result $s)
                (canon lift (core func $i "read-one"))))
    "#,
    )?;
    let instance = Linker::new(store.engine())
        .instantiate_async(&mut store, &component)
        .await?;
    let read_one = instance.get_typed_func::<(StreamAny,), (StreamAny,)>(&mut store, "read-one")?;
    let stream = StreamReader::new(&mut store, Tagged(3, vec![11_u32, 22, 33]))?
        .try_into_stream_any(&mut store)?;
    let (stream,) = read_one.call_async(&mut store, (stream,)).await?;
    let stream = match stream.try_into_producer::<Tagged<u32>>(&mut store) {
        Ok(_) => panic!("the producer must retain its pending items"),
        Err(stream) => stream,
    };
    let (consumer, done) = Collect::<u32>::new();
    stream
        .try_into_stream_reader::<u32>()?
        .pipe(&mut store, consumer)?;
    assert_eq!(store.run_concurrent(async |_| done.await).await??, [22, 33]);
    Ok(())
}
