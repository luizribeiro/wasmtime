//! Implementation of [`FutureAny`] and [`StreamAny`].

use crate::component::concurrent::futures_and_streams::{
    self, HostPayloadType, TransmitKind, TransmitOrigin, ValItems,
};
use crate::component::func::{LiftContext, LowerContext, desc};
use crate::component::matching::InstanceType;
use crate::component::resources::HostResourceIndex;
use crate::component::types::{FutureType, StreamType};
use crate::component::{
    ComponentInstanceId, ComponentType, FutureConsumer, FutureProducer, FutureReader, Lift, Lower,
    StreamConsumer, StreamProducer, StreamReader, Val,
};
use crate::store::StoreOpaque;
use crate::{AsContextMut, Result, bail, ensure};
use core::any::TypeId;
use core::mem::MaybeUninit;
use wasmtime_environ::component::{
    CanonicalAbiInfo, InterfaceType, TypeFutureTableIndex, TypeStreamTableIndex,
};

/// Represents a type-erased component model `future`.
///
/// Embedders can use this type when they do not know the payload type at
/// compile time. Use [`FutureAny::ty`] to inspect the component model type
/// when it is known.
///
/// # Closing futures
///
/// This handle is owned by a [`Store`]. Close an unused handle with
/// [`FutureAny::close`]. Otherwise, its resources stay in the store until the
/// store is dropped. Piping the future or lowering it into a guest transfers
/// ownership of the handle.
///
/// Note that special care should be taken when handling `FutureAny` in async
/// functions. In this scenario an async host function can be cancelled
/// (dropped) at any time and if a `FutureAny` it holds isn't closed then the
/// future will be leaked within the store until the store is dropped.
///
/// # Cloning
///
/// Cloning a [`FutureAny`] does not duplicate the underlying future: all clones
/// refer to the same read end, whose ownership can only be transferred once.
/// After one clone has been lowered into a guest, piped, or closed, attempting
/// any of those with another clone returns an error.
///
/// [`Store`]: crate::Store
#[derive(Debug, Clone, PartialEq)]
pub struct FutureAny {
    idx: HostResourceIndex,
    ty: PayloadType<FutureType>,
}

impl FutureAny {
    /// Create a new future of type `ty` whose value is written by `producer`
    /// as a [`Val`].
    ///
    /// This is the dynamically typed counterpart of [`FutureReader::new`].
    /// The value is not checked against `ty` until it is lowered into a
    /// guest, with the same rules as arguments to
    /// [`Func::call`](crate::component::Func::call); a value of the wrong type
    /// then fails that read. A value passed to a host consumer with
    /// [`FutureAny::pipe`] is moved as it is, without being checked.
    /// For a payload containing a guest resource, use the type from the
    /// destination instance, such as the parameter type of an exported
    /// function obtained with [`Func::ty`](crate::component::Func::ty).
    ///
    /// # Errors
    ///
    /// Returns an error if `ty` has no payload type (`future` rather than
    /// `future<T>`), if the resource table for this store is full, or if
    /// [`Config::concurrency_support`] is not enabled.
    ///
    /// [`Config::concurrency_support`]: crate::Config::concurrency_support
    pub fn new<S: AsContextMut>(
        store: S,
        ty: FutureType,
        producer: impl FutureProducer<S::Data, Item = Val>,
    ) -> Result<Self> {
        ensure!(
            ty.ty().is_some(),
            "payload-less futures have no `Val` value to write"
        );
        Ok(FutureAny {
            idx: futures_and_streams::new_host_future::<_, _, ValItems>(
                store,
                producer,
                HostPayloadType::Future(ty.clone()),
            )?,
            ty: PayloadType::Guest(ty),
        })
    }

    /// Attempts to convert this [`FutureAny`] to a [`FutureReader<T>`]
    /// with a statically known type.
    ///
    /// A reader for a future created with [`FutureAny::new`] can still be
    /// passed to a guest. To consume its value on the host, use
    /// [`FutureAny::pipe`] with a [`Val`] consumer.
    ///
    /// # Errors
    ///
    /// This function will return an error if `T` does not match the type of
    /// value on this future.
    pub fn try_into_future_reader<T>(self) -> Result<FutureReader<T>>
    where
        T: ComponentType + 'static,
    {
        self.ty
            .typecheck_host::<T>(FutureType::equivalent_payload_host::<T>)?;
        Ok(FutureReader::new_(self.idx))
    }

    /// Returns the component model type of this future, if known.
    ///
    /// This is `None` for a future created by the host with a statically typed
    /// producer, such as [`FutureReader::new`], which was then converted with
    /// [`FutureAny::try_from_future_reader`] without passing through a guest.
    /// Such futures have only a Rust type, not a component model type.
    pub fn ty(&self) -> Option<FutureType> {
        match &self.ty {
            PayloadType::Guest(ty) => Some(ty.clone()),
            PayloadType::Host { .. } => None,
        }
    }

    /// Set the consumer that accepts the value of this future as a [`Val`].
    ///
    /// This is the dynamically typed counterpart of [`FutureReader::pipe`].
    /// The consumer reads the value with [`Source::read_vals`]. A value written
    /// by a guest is lifted as a [`Val`] of the payload type reported by
    /// [`FutureAny::ty`]. A value written by a host producer of [`Val`]s, see
    /// [`FutureAny::new`], is moved to the consumer as it is, without being
    /// checked against that type.
    ///
    /// [`Source::read_vals`]: crate::component::Source::read_vals
    ///
    /// # Errors
    ///
    /// Returns an error if:
    ///
    /// * this future has no payload type (`future` rather than `future<T>`),
    /// * this future was created by the host with a statically typed
    ///   producer, which must be read with a statically typed consumer,
    /// * this future has already been closed or otherwise transferred (e.g.
    ///   lowered into a guest), or does not belong to `store`.
    ///
    /// In the first two cases the future is left open, so a clone of this
    /// [`FutureAny`] can still be used to close it.
    pub fn pipe<S: AsContextMut>(
        self,
        store: S,
        consumer: impl FutureConsumer<S::Data, Item = Val>,
    ) -> Result<()> {
        if let PayloadType::Guest(ty) = &self.ty
            && ty.ty().is_none()
        {
            bail!("payload-less futures have no `Val` value to read");
        }
        futures_and_streams::pipe_future(store, self.idx, consumer)
    }

    /// Attempts to convert `reader` to a [`FutureAny`], erasing its statically
    /// known type.
    ///
    /// # Errors
    ///
    /// This function will return an error if `reader` does not belong to
    /// `store`.
    pub fn try_from_future_reader<T>(
        mut store: impl AsContextMut,
        reader: FutureReader<T>,
    ) -> Result<Self>
    where
        T: ComponentType + 'static,
    {
        let store = store.as_context_mut();
        let ty = match store.0.transmit_origin(reader.idx())? {
            TransmitOrigin::Host { typecheck, .. } => match typecheck {
                HostPayloadType::Future(ty) => PayloadType::Guest(ty),
                HostPayloadType::Typed(_) => PayloadType::new_host::<T>(),
                HostPayloadType::Stream(_) => bail!("not a future"),
            },
            TransmitOrigin::GuestFuture(id, ty) => PayloadType::new_guest_future(store.0, id, ty),
            TransmitOrigin::GuestStream(..) => bail!("not a future"),
        };
        Ok(FutureAny {
            idx: reader.idx(),
            ty,
        })
    }

    fn lift_from_index(cx: &mut LiftContext<'_>, ty: InterfaceType, index: u32) -> Result<Self> {
        let idx = futures_and_streams::lift_index_to_future(cx, ty, index)?;
        let InterfaceType::Future(ty) = ty else {
            unreachable!()
        };
        let ty = cx.types[ty].ty;
        Ok(FutureAny {
            idx,
            // Note that this future might actually be a host-originating
            // future which means that this ascription of "the type is the
            // guest" may be slightly in accurate. The guest, however, has the
            // most accurate view of what type this future has so that should
            // be reasonable to ascribe as the type here regardless.
            ty: PayloadType::Guest(FutureType::from(ty, &cx.instance_type())),
        })
    }

    /// Close this `FutureAny`.
    ///
    /// This drops a host producer or causes a guest writer to observe
    /// `DROPPED`.
    ///
    /// # Errors
    ///
    /// Returns an error if this future has already been closed or otherwise
    /// transferred (e.g. lowered into a guest), or if it does not belong to
    /// `store`.
    pub fn close(&mut self, mut store: impl AsContextMut) -> Result<()> {
        futures_and_streams::future_close(store.as_context_mut().0, self.idx)
    }
}

unsafe impl ComponentType for FutureAny {
    const ABI: CanonicalAbiInfo = CanonicalAbiInfo::SCALAR4;

    type Lower = <u32 as ComponentType>::Lower;

    fn typecheck(ty: &InterfaceType, _types: &InstanceType<'_>) -> Result<()> {
        match ty {
            InterfaceType::Future(_) => Ok(()),
            other => bail!("expected `future`, found `{}`", desc(other)),
        }
    }
}

unsafe impl Lower for FutureAny {
    fn linear_lower_to_flat<T>(
        &self,
        cx: &mut LowerContext<'_, T>,
        ty: InterfaceType,
        dst: &mut MaybeUninit<Self::Lower>,
    ) -> Result<()> {
        futures_and_streams::lower_future_to_index(self.idx, cx, ty, false)?.linear_lower_to_flat(
            cx,
            InterfaceType::U32,
            dst,
        )
    }

    fn linear_lower_to_memory<T>(
        &self,
        cx: &mut LowerContext<'_, T>,
        ty: InterfaceType,
        offset: usize,
    ) -> Result<()> {
        futures_and_streams::lower_future_to_index(self.idx, cx, ty, false)?.linear_lower_to_memory(
            cx,
            InterfaceType::U32,
            offset,
        )
    }
}

unsafe impl Lift for FutureAny {
    fn linear_lift_from_flat(
        cx: &mut LiftContext<'_>,
        ty: InterfaceType,
        src: &Self::Lower,
    ) -> Result<Self> {
        let index = u32::linear_lift_from_flat(cx, InterfaceType::U32, src)?;
        Self::lift_from_index(cx, ty, index)
    }

    fn linear_lift_from_memory(
        cx: &mut LiftContext<'_>,
        ty: InterfaceType,
        bytes: &[u8],
    ) -> Result<Self> {
        let index = u32::linear_lift_from_memory(cx, InterfaceType::U32, bytes)?;
        Self::lift_from_index(cx, ty, index)
    }
}

/// Represents a type-erased component model `stream`.
///
/// Use this type when the stream's payload type is unknown at compile time.
/// [`StreamAny::ty`] returns its component model type when available.
///
/// # Closing streams
///
/// Call [`StreamAny::close`] to release a read end still owned by the host.
/// Dropping the last handle without releasing the read end leaves it
/// allocated until its [`Store`] is dropped.
///
/// This also applies when cancelling an async host function that holds a
/// [`StreamAny`].
///
/// # Cloning
///
/// All clones share the same read end. A successful transfer to a guest,
/// pipe, close, or producer recovery consumes that read end for every clone.
///
/// [`Store`]: crate::Store
#[derive(Debug, Clone, PartialEq)]
pub struct StreamAny {
    idx: HostResourceIndex,
    ty: PayloadType<StreamType>,
}

impl StreamAny {
    /// Create a new stream of type `ty` whose items are written by `producer`
    /// as [`Val`]s.
    ///
    /// Items are checked against `ty` as they are lowered into a guest. A
    /// mismatch traps the guest. See [`StreamAny::pipe`] for host reads.
    /// For a payload containing a guest resource, use the type from the
    /// destination instance, such as the parameter type of an exported
    /// function obtained with [`Func::ty`](crate::component::Func::ty).
    ///
    /// # Errors
    ///
    /// Returns an error if `ty` has no payload type (`stream` rather than
    /// `stream<T>`), if the resource table for this store is full, or if
    /// [`Config::concurrency_support`] is not enabled.
    ///
    /// [`Config::concurrency_support`]: crate::Config::concurrency_support
    pub fn new<S: AsContextMut>(
        store: S,
        ty: StreamType,
        producer: impl StreamProducer<S::Data, Item = Val>,
    ) -> Result<Self> {
        ensure!(
            ty.ty().is_some(),
            "payload-less streams have no `Val` items to write"
        );
        Ok(StreamAny {
            idx: futures_and_streams::new_host_transmit::<_, _, ValItems>(
                store,
                TransmitKind::Stream,
                producer,
                HostPayloadType::Stream(ty.clone()),
            )?,
            ty: PayloadType::Guest(ty),
        })
    }

    /// Attempts to convert this [`StreamAny`] to a [`StreamReader<T>`]
    /// with a statically known type.
    ///
    /// For direct host reads from a [`Val`] producer, use [`StreamAny::pipe`].
    ///
    /// # Errors
    ///
    /// This function will return an error if `T` does not match the type of
    /// value on this stream.
    pub fn try_into_stream_reader<T>(self) -> Result<StreamReader<T>>
    where
        T: ComponentType + 'static,
    {
        self.ty
            .typecheck_host::<T>(StreamType::equivalent_payload_host::<T>)?;
        Ok(StreamReader::new_(self.idx))
    }

    /// Returns the component model type of this stream, if known.
    ///
    /// Streams lifted as `StreamAny` from a guest carry their component type.
    /// Erasing a reader from a statically typed host producer yields only its Rust type.
    pub fn ty(&self) -> Option<StreamType> {
        match &self.ty {
            PayloadType::Guest(ty) => Some(ty.clone()),
            PayloadType::Host { .. } => None,
        }
    }

    /// Recover the host producer or a value it converts itself into.
    ///
    /// The producer's [`StreamProducer::try_into`] receives any pending items
    /// and the requested `TypeId`. A successful recovery consumes the read
    /// end. A failed attempt returns the stream.
    ///
    /// # Panics
    ///
    /// Panics if the read end has already been closed or transferred, or if
    /// it belongs to another store.
    pub fn try_into_producer<V: 'static>(self, store: impl AsContextMut) -> Result<V, Self> {
        // `StreamReader::try_into` only consults the producer, never its own
        // item type, so `Val` stands in for whatever this stream's items are.
        StreamReader::<Val>::new_(self.idx)
            .try_into(store)
            .map_err(|_| self)
    }

    /// Attach a consumer that reads stream items as [`Val`]s using
    /// [`crate::component::Source::read_vals`]. A host producer's [`Val`]
    /// items are passed through as supplied.
    ///
    /// # Errors
    ///
    /// Returns an error if the stream is closed, transferred, or owned by another
    /// store. A payload-less stream or a typed host stream is rejected and can
    /// still be closed through a clone of the handle.
    pub fn pipe<S: AsContextMut>(
        self,
        store: S,
        consumer: impl StreamConsumer<S::Data, Item = Val>,
    ) -> Result<()> {
        if let PayloadType::Guest(ty) = &self.ty
            && ty.ty().is_none()
        {
            bail!("payload-less streams have no `Val` items to read");
        }
        StreamReader::<Val>::new_(self.idx).pipe(store, consumer)
    }

    /// Attempts to convert `reader` to a [`StreamAny`], erasing its statically
    /// known type.
    ///
    /// # Errors
    ///
    /// This function will return an error if `reader` does not belong to
    /// `store`.
    pub fn try_from_stream_reader<T>(
        mut store: impl AsContextMut,
        reader: StreamReader<T>,
    ) -> Result<Self>
    where
        T: ComponentType + 'static,
    {
        let store = store.as_context_mut();
        let ty = match store.0.transmit_origin(reader.idx())? {
            TransmitOrigin::Host { typecheck, .. } => match typecheck {
                HostPayloadType::Stream(ty) => PayloadType::Guest(ty),
                HostPayloadType::Typed(_) => PayloadType::new_host::<T>(),
                HostPayloadType::Future(_) => bail!("not a stream"),
            },
            TransmitOrigin::GuestStream(id, ty) => PayloadType::new_guest_stream(store.0, id, ty),
            TransmitOrigin::GuestFuture(..) => bail!("not a stream"),
        };
        Ok(StreamAny {
            idx: reader.idx(),
            ty,
        })
    }

    fn lift_from_index(cx: &mut LiftContext<'_>, ty: InterfaceType, index: u32) -> Result<Self> {
        let idx = futures_and_streams::lift_index_to_stream(cx, ty, index)?;
        let InterfaceType::Stream(ty) = ty else {
            unreachable!()
        };
        let ty = cx.types[ty].ty;
        Ok(StreamAny {
            idx,
            // Note that this stream might actually be a host-originating, but
            // see the documentation in `FutureAny::lift_from_index` for why
            // this should be ok.
            ty: PayloadType::Guest(StreamType::from(ty, &cx.instance_type())),
        })
    }

    /// Close this `StreamAny`.
    ///
    /// This will close this stream and cause any write that happens later to
    /// returned `DROPPED`.
    ///
    /// # Errors
    ///
    /// Returns an error if this stream has already been closed or otherwise
    /// transferred (e.g. lowered into a guest), or if it does not belong to
    /// `store`.
    pub fn close(&mut self, mut store: impl AsContextMut) -> Result<()> {
        futures_and_streams::stream_close(store.as_context_mut().0, self.idx)
    }
}

unsafe impl ComponentType for StreamAny {
    const ABI: CanonicalAbiInfo = CanonicalAbiInfo::SCALAR4;

    type Lower = <u32 as ComponentType>::Lower;

    fn typecheck(ty: &InterfaceType, _types: &InstanceType<'_>) -> Result<()> {
        match ty {
            InterfaceType::Stream(_) => Ok(()),
            other => bail!("expected `stream`, found `{}`", desc(other)),
        }
    }
}

unsafe impl Lower for StreamAny {
    fn linear_lower_to_flat<T>(
        &self,
        cx: &mut LowerContext<'_, T>,
        ty: InterfaceType,
        dst: &mut MaybeUninit<Self::Lower>,
    ) -> Result<()> {
        futures_and_streams::lower_stream_to_index(self.idx, cx, ty, false)?.linear_lower_to_flat(
            cx,
            InterfaceType::U32,
            dst,
        )
    }

    fn linear_lower_to_memory<T>(
        &self,
        cx: &mut LowerContext<'_, T>,
        ty: InterfaceType,
        offset: usize,
    ) -> Result<()> {
        futures_and_streams::lower_stream_to_index(self.idx, cx, ty, false)?.linear_lower_to_memory(
            cx,
            InterfaceType::U32,
            offset,
        )
    }
}

unsafe impl Lift for StreamAny {
    fn linear_lift_from_flat(
        cx: &mut LiftContext<'_>,
        ty: InterfaceType,
        src: &Self::Lower,
    ) -> Result<Self> {
        let index = u32::linear_lift_from_flat(cx, InterfaceType::U32, src)?;
        Self::lift_from_index(cx, ty, index)
    }

    fn linear_lift_from_memory(
        cx: &mut LiftContext<'_>,
        ty: InterfaceType,
        bytes: &[u8],
    ) -> Result<Self> {
        let index = u32::linear_lift_from_memory(cx, InterfaceType::U32, bytes)?;
        Self::lift_from_index(cx, ty, index)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum PayloadType<T> {
    Guest(T),
    Host(TypeId),
}

impl PayloadType<FutureType> {
    fn new_guest_future(
        store: &StoreOpaque,
        id: ComponentInstanceId,
        ty: TypeFutureTableIndex,
    ) -> Self {
        let types = InstanceType::new(&store.component_instance(id));
        let ty = types.types[ty].ty;
        PayloadType::Guest(FutureType::from(ty, &types))
    }
}

impl PayloadType<StreamType> {
    fn new_guest_stream(
        store: &StoreOpaque,
        id: ComponentInstanceId,
        ty: TypeStreamTableIndex,
    ) -> Self {
        let types = InstanceType::new(&store.component_instance(id));
        let ty = types.types[ty].ty;
        PayloadType::Guest(StreamType::from(ty, &types))
    }
}

impl<T> PayloadType<T> {
    fn new_host<P>() -> Self
    where
        P: ComponentType + 'static,
    {
        PayloadType::Host(TypeId::of::<P>())
    }

    fn typecheck_host<P>(&self, equivalent: fn(&T) -> Result<()>) -> Result<()>
    where
        P: ComponentType + 'static,
    {
        match self {
            Self::Guest(ty) => equivalent(ty),
            Self::Host(id) => {
                if *id == TypeId::of::<P>() {
                    Ok(())
                } else {
                    bail!("future or stream payload types differ")
                }
            }
        }
    }
}
