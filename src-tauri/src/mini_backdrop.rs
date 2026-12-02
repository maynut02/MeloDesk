//! Native Windows 11 hardware-accelerated Gaussian blur backdrop for the floating mini player
//! (`mini-player`) and its separate owned detached queue window (`mini-queue`).
//!
//! Uses a single shared `Windows.UI.Composition::Compositor` + D2D1 `GaussianBlur` / `Saturation`
//! `CompositionEffectBrush` driving TWO `DesktopWindowTarget`s (`isTopmost = false` underneath
//! each transparent WebView2 child HWND):
//! - `pill`: 64px stadium (`r = 32px`) inside `mini-player`
//! - `queue`: 304px rounded card (`r = 28px`) inside `mini-queue`, with fused GPU
//!   `Opacity` + `Offset` + `Scale` choreography for both `Up` and `Down` placement!
//!
//! Gracefully returns `false` on Windows 10 or any environment where host backdrop composition is
//! unavailable, preserving the high-opacity CSS fallback surface.

#[cfg(windows)]
mod imp {
    use crate::window_mode::{
        MINI_PAD_TOP, MINI_PAD_X, MINI_PILL_HEIGHT, MINI_QUEUE_CORNER_RADIUS, MINI_QUEUE_PAD_TOP,
        MINI_QUEUE_PAD_X, MINI_QUEUE_PANEL_HEIGHT,
    };
    use std::cell::{Cell, RefCell};
    use std::mem::size_of;
    use windows::Foundation::{IPropertyValue, PropertyValue, TimeSpan};
    use windows::Graphics::Effects::{
        IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectSource_Impl, IGraphicsEffect_Impl,
    };
    use windows::System::{DispatcherQueue, DispatcherQueueController};
    use windows::UI::Composition::Desktop::DesktopWindowTarget;
    use windows::UI::Composition::{
        CompositionBackdropBrush, CompositionEffectBrush, CompositionEffectSourceParameter,
        CompositionGeometricClip, CompositionRoundedRectangleGeometry, Compositor, ContainerVisual,
        CubicBezierEasingFunction, ScalarKeyFrameAnimation, SpriteVisual, Vector3KeyFrameAnimation,
    };
    use windows::Win32::Foundation::{E_INVALIDARG, HWND};
    use windows::Win32::Graphics::Direct2D::Common::D2D1_BORDER_MODE_HARD;
    use windows::Win32::Graphics::Direct2D::{
        CLSID_D2D1GaussianBlur, CLSID_D2D1Saturation, D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED,
    };
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
    use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
    use windows::Win32::System::WinRT::Graphics::Direct2D::{
        IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
        GRAPHICS_EFFECT_PROPERTY_MAPPING,
    };
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE,
        DQTYPE_THREAD_CURRENT,
    };
    use windows_core::{implement, Interface, BOOL, GUID, HSTRING, PCWSTR};
    use windows_numerics::{Vector2, Vector3};

    const BLUR_INSET_LOGICAL: f32 = 0.5;
    const BLUR_STD_DEV: f32 = 26.0;
    const BLUR_SATURATION: f32 = 1.45;
    /// 100ns ticks per millisecond for `Windows::Foundation::TimeSpan`.
    const TICKS_PER_MS: i64 = 10_000;
    const QUEUE_FADE_IN_MS: i64 = 180;
    const QUEUE_FADE_OUT_MS: i64 = 150;
    const QUEUE_TRANSFORM_IN_MS: i64 = 240;
    const QUEUE_TRANSFORM_OUT_MS: i64 = 180;
    const QUEUE_OFFSET_LOGICAL: f32 = 8.0;
    const QUEUE_SCALE_CLOSED: f32 = 0.975;

    #[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
    struct GaussianBlurEffect {
        name: HSTRING,
        source: IGraphicsEffectSource,
        std_dev: f32,
    }

    impl IGraphicsEffectSource_Impl for GaussianBlurEffect_Impl {}

    impl IGraphicsEffect_Impl for GaussianBlurEffect_Impl {
        fn Name(&self) -> windows_core::Result<HSTRING> {
            Ok(self.name.clone())
        }

        fn SetName(&self, _name: &HSTRING) -> windows_core::Result<()> {
            Ok(())
        }
    }

    impl IGraphicsEffectD2D1Interop_Impl for GaussianBlurEffect_Impl {
        fn GetEffectId(&self) -> windows_core::Result<GUID> {
            Ok(CLSID_D2D1GaussianBlur)
        }

        fn GetNamedPropertyMapping(
            &self,
            _name: &PCWSTR,
            _index: *mut u32,
            _mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
        ) -> windows_core::Result<()> {
            Err(E_INVALIDARG.into())
        }

        fn GetPropertyCount(&self) -> windows_core::Result<u32> {
            Ok(3)
        }

        fn GetProperty(&self, index: u32) -> windows_core::Result<IPropertyValue> {
            let val = match index {
                // D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION = 0
                0 => PropertyValue::CreateSingle(self.std_dev)?,
                // D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION = 1
                1 => PropertyValue::CreateUInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32)?,
                // D2D1_GAUSSIANBLUR_PROP_BORDER_MODE = 2
                2 => PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD.0 as u32)?,
                _ => return Err(E_INVALIDARG.into()),
            };
            val.cast()
        }

        fn GetSource(&self, index: u32) -> windows_core::Result<IGraphicsEffectSource> {
            if index == 0 {
                Ok(self.source.clone())
            } else {
                Err(E_INVALIDARG.into())
            }
        }

        fn GetSourceCount(&self) -> windows_core::Result<u32> {
            Ok(1)
        }
    }

    #[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
    struct SaturationEffect {
        name: HSTRING,
        source: IGraphicsEffectSource,
        saturation: f32,
    }

    impl IGraphicsEffectSource_Impl for SaturationEffect_Impl {}

    impl IGraphicsEffect_Impl for SaturationEffect_Impl {
        fn Name(&self) -> windows_core::Result<HSTRING> {
            Ok(self.name.clone())
        }

        fn SetName(&self, _name: &HSTRING) -> windows_core::Result<()> {
            Ok(())
        }
    }

    impl IGraphicsEffectD2D1Interop_Impl for SaturationEffect_Impl {
        fn GetEffectId(&self) -> windows_core::Result<GUID> {
            Ok(CLSID_D2D1Saturation)
        }

        fn GetNamedPropertyMapping(
            &self,
            _name: &PCWSTR,
            _index: *mut u32,
            _mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
        ) -> windows_core::Result<()> {
            Err(E_INVALIDARG.into())
        }

        fn GetPropertyCount(&self) -> windows_core::Result<u32> {
            Ok(1)
        }

        fn GetProperty(&self, index: u32) -> windows_core::Result<IPropertyValue> {
            if index == 0 {
                // D2D1_SATURATION_PROP_SATURATION = 0
                PropertyValue::CreateSingle(self.saturation)?.cast()
            } else {
                Err(E_INVALIDARG.into())
            }
        }

        fn GetSource(&self, index: u32) -> windows_core::Result<IGraphicsEffectSource> {
            if index == 0 {
                Ok(self.source.clone())
            } else {
                Err(E_INVALIDARG.into())
            }
        }

        fn GetSourceCount(&self) -> windows_core::Result<u32> {
            Ok(1)
        }
    }

    struct SharedCompositor {
        opacity_prop: HSTRING,
        offset_prop: HSTRING,
        scale_prop: HSTRING,
        ease: Option<CubicBezierEasingFunction>,
        fade_in_anim: Option<ScalarKeyFrameAnimation>,
        fade_out_anim: Option<ScalarKeyFrameAnimation>,
        scale_in_anim: Option<Vector3KeyFrameAnimation>,
        scale_out_anim: Option<Vector3KeyFrameAnimation>,
        offset_in_anim: Option<Vector3KeyFrameAnimation>,
        effect_brush: CompositionEffectBrush,
        host_backdrop: CompositionBackdropBrush,
        compositor: Compositor,
    }

    struct SharedQueueInputs {
        compositor: Compositor,
        effect_brush: CompositionEffectBrush,
        opacity_prop: HSTRING,
        offset_prop: HSTRING,
        scale_prop: HSTRING,
    }

    impl SharedCompositor {
        fn queue_inputs(&self) -> SharedQueueInputs {
            SharedQueueInputs {
                compositor: self.compositor.clone(),
                effect_brush: self.effect_brush.clone(),
                opacity_prop: self.opacity_prop.clone(),
                offset_prop: self.offset_prop.clone(),
                scale_prop: self.scale_prop.clone(),
            }
        }
    }

    impl Drop for SharedCompositor {
        fn drop(&mut self) {
            if let Some(ref anim) = self.fade_in_anim {
                let _ = anim.Close();
            }
            if let Some(ref anim) = self.fade_out_anim {
                let _ = anim.Close();
            }
            if let Some(ref anim) = self.scale_in_anim {
                let _ = anim.Close();
            }
            if let Some(ref anim) = self.scale_out_anim {
                let _ = anim.Close();
            }
            if let Some(ref anim) = self.offset_in_anim {
                let _ = anim.Close();
            }
            if let Some(ref ease) = self.ease {
                let _ = ease.Close();
            }
            let _ = self.effect_brush.Close();
            let _ = self.host_backdrop.Close();
            let _ = self.compositor.Close();
        }
    }

    struct PillBackdrop {
        pill_geo: CompositionRoundedRectangleGeometry,
        pill_clip: CompositionGeometricClip,
        pill_visual: SpriteVisual,
        root: ContainerVisual,
        target: DesktopWindowTarget,
        last_scale: f32,
        last_pill_w_px: f32,
    }

    impl Drop for PillBackdrop {
        fn drop(&mut self) {
            let _ = self.pill_visual.SetClip(None);
            let _ = self.pill_visual.SetBrush(None);
            if let Ok(children) = self.root.Children() {
                let _ = children.RemoveAll();
            }
            let _ = self.target.SetRoot(None);
            let _ = self.pill_clip.Close();
            let _ = self.pill_geo.Close();
            let _ = self.pill_visual.Close();
            let _ = self.root.Close();
            let _ = self.target.Close();
        }
    }

    struct QueueBackdrop {
        opacity_prop: HSTRING,
        offset_prop: HSTRING,
        scale_prop: HSTRING,
        offset_out_anim: Option<Vector3KeyFrameAnimation>,
        offset_out_key: Option<(u32, bool)>,
        queue_geo: CompositionRoundedRectangleGeometry,
        queue_clip: CompositionGeometricClip,
        queue_visual: SpriteVisual,
        root: ContainerVisual,
        target: DesktopWindowTarget,
        last_scale: f32,
        last_pill_w_px: f32,
        last_queue_h_px: f32,
        last_side_up: bool,
        visible: bool,
        target_open: bool,
    }

    impl Drop for QueueBackdrop {
        fn drop(&mut self) {
            let _ = self.root.StopAnimation(&self.offset_prop);
            let _ = self.queue_visual.StopAnimation(&self.opacity_prop);
            let _ = self.queue_visual.StopAnimation(&self.scale_prop);
            let _ = self.queue_visual.SetClip(None);
            let _ = self.queue_visual.SetBrush(None);
            if let Ok(children) = self.root.Children() {
                let _ = children.RemoveAll();
            }
            let _ = self.target.SetRoot(None);
            if let Some(ref anim) = self.offset_out_anim {
                let _ = anim.Close();
            }
            let _ = self.queue_clip.Close();
            let _ = self.queue_geo.Close();
            let _ = self.queue_visual.Close();
            let _ = self.root.Close();
            let _ = self.target.Close();
        }
    }

    struct BackdropRuntime {
        // Deterministic reverse-order teardown: Rust drops struct fields top-to-bottom,
        // so BOTH DesktopWindowTargets and their visuals close BEFORE `shared`'s brush & compositor.
        queue: Option<QueueBackdrop>,
        pill: Option<PillBackdrop>,
        shared: SharedCompositor,
    }

    thread_local! {
        static DISPATCHER_QUEUE: RefCell<Option<DispatcherQueueController>> = const { RefCell::new(None) };
        static ACTIVE_BACKDROP: RefCell<Option<BackdropRuntime>> = const { RefCell::new(None) };
        static BACKDROP_EPOCH: Cell<u64> = const { Cell::new(0) };
    }

    fn ensure_dispatcher_queue() {
        let already_stored = DISPATCHER_QUEUE.with(|slot| {
            slot.try_borrow().map(|g| g.is_some()).unwrap_or(true)
        });
        if already_stored || DispatcherQueue::GetForCurrentThread().is_ok() {
            return;
        }
        let options = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        };
        if let Ok(controller) = unsafe { CreateDispatcherQueueController(options) } {
            let mut pending = Some(controller);
            let prev = DISPATCHER_QUEUE.with(|slot| {
                slot.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.replace(pending.take().unwrap()))
            });
            drop(pending);
            drop(prev);
        }
    }

    fn with_active_backdrop_mut<R>(f: impl FnOnce(&mut BackdropRuntime) -> R) -> Option<R> {
        let epoch = BACKDROP_EPOCH.with(Cell::get);
        let mut rt = ACTIVE_BACKDROP.with(|slot| {
            slot.try_borrow_mut().ok().and_then(|mut g| g.take())
        })?;
        let res = f(&mut rt);
        if BACKDROP_EPOCH.with(Cell::get) == epoch {
            let mut pending = Some(rt);
            let discard = ACTIVE_BACKDROP.with(|slot| {
                slot.try_borrow_mut().ok().and_then(|mut g| {
                    if g.is_none() {
                        *g = pending.take();
                        None
                    } else {
                        pending.take()
                    }
                })
            });
            drop(pending);
            drop(discard);
        } else {
            drop(rt);
        }
        Some(res)
    }

    fn enable_host_backdrop_brush(hwnd: HWND) -> windows_core::Result<()> {
        let enable = BOOL(1);
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&enable as *const BOOL).cast(),
                size_of::<BOOL>() as u32,
            )
        }
    }

    fn create_scalar_anim(
        compositor: &Compositor,
        ease: Option<&CubicBezierEasingFunction>,
        dur_ms: i64,
        target: f32,
    ) -> Option<ScalarKeyFrameAnimation> {
        let anim = compositor.CreateScalarKeyFrameAnimation().ok()?;
        anim.SetDuration(TimeSpan {
            Duration: dur_ms * TICKS_PER_MS,
        })
        .ok()?;
        if let Some(ease) = ease {
            anim.InsertKeyFrameWithEasingFunction(1.0, target, ease)
                .ok()?;
        } else {
            anim.InsertKeyFrame(1.0, target).ok()?;
        }
        Some(anim)
    }

    fn create_vec3_anim(
        compositor: &Compositor,
        ease: Option<&CubicBezierEasingFunction>,
        dur_ms: i64,
        target: Vector3,
    ) -> Option<Vector3KeyFrameAnimation> {
        let anim = compositor.CreateVector3KeyFrameAnimation().ok()?;
        anim.SetDuration(TimeSpan {
            Duration: dur_ms * TICKS_PER_MS,
        })
        .ok()?;
        if let Some(ease) = ease {
            anim.InsertKeyFrameWithEasingFunction(1.0, target, ease)
                .ok()?;
        } else {
            anim.InsertKeyFrame(1.0, target).ok()?;
        }
        Some(anim)
    }

    fn create_shared_compositor() -> windows_core::Result<SharedCompositor> {
        ensure_dispatcher_queue();

        let compositor = Compositor::new()?;
        let source_param = CompositionEffectSourceParameter::Create(&HSTRING::from("backdrop"))?;
        let blur_effect: IGraphicsEffectSource = GaussianBlurEffect {
            name: HSTRING::from("MiniBlur"),
            source: source_param.cast()?,
            std_dev: BLUR_STD_DEV,
        }
        .into();
        let sat_effect: IGraphicsEffect = SaturationEffect {
            name: HSTRING::from("MiniSat"),
            source: blur_effect,
            saturation: BLUR_SATURATION,
        }
        .into();

        let factory = compositor.CreateEffectFactory(&sat_effect)?;
        let effect_brush = factory.CreateBrush()?;
        let host_backdrop = compositor.CreateHostBackdropBrush()?;
        effect_brush.SetSourceParameter(&HSTRING::from("backdrop"), &host_backdrop)?;

        let ease = compositor
            .CreateCubicBezierEasingFunction(Vector2::new(0.23, 1.0), Vector2::new(0.32, 1.0))
            .ok();
        let fade_in_anim =
            create_scalar_anim(&compositor, ease.as_ref(), QUEUE_FADE_IN_MS, 1.0);
        let fade_out_anim =
            create_scalar_anim(&compositor, ease.as_ref(), QUEUE_FADE_OUT_MS, 0.0);
        let scale_in_anim = create_vec3_anim(
            &compositor,
            ease.as_ref(),
            QUEUE_TRANSFORM_IN_MS,
            Vector3::new(1.0, 1.0, 1.0),
        );
        let scale_out_anim = create_vec3_anim(
            &compositor,
            ease.as_ref(),
            QUEUE_TRANSFORM_OUT_MS,
            Vector3::new(QUEUE_SCALE_CLOSED, QUEUE_SCALE_CLOSED, 1.0),
        );
        let offset_in_anim = create_vec3_anim(
            &compositor,
            ease.as_ref(),
            QUEUE_TRANSFORM_IN_MS,
            Vector3::new(0.0, 0.0, 0.0),
        );

        Ok(SharedCompositor {
            opacity_prop: HSTRING::from("Opacity"),
            offset_prop: HSTRING::from("Offset"),
            scale_prop: HSTRING::from("Scale"),
            ease,
            fade_in_anim,
            fade_out_anim,
            scale_in_anim,
            scale_out_anim,
            offset_in_anim,
            effect_brush,
            host_backdrop,
            compositor,
        })
    }

    impl PillBackdrop {
        fn create(
            shared: &SharedCompositor,
            hwnd: HWND,
            pill_width_logical: f64,
            scale: f64,
        ) -> windows_core::Result<Self> {
            enable_host_backdrop_brush(hwnd)?;

            let interop: ICompositorDesktopInterop = shared.compositor.cast()?;
            // `isTopmost = false` places the blurred backdrop visual strictly underneath the
            // WebView2 child HWND (`Chrome_WidgetWin_0`), so CSS tint, text, and shadows paint on top.
            let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, false)? };
            let root = shared.compositor.CreateContainerVisual()?;

            let pill_visual = shared.compositor.CreateSpriteVisual()?;
            pill_visual.SetBrush(&shared.effect_brush)?;
            let pill_geo = shared.compositor.CreateRoundedRectangleGeometry()?;
            let pill_clip = shared
                .compositor
                .CreateGeometricClipWithGeometry(&pill_geo)?;
            pill_visual.SetClip(&pill_clip)?;

            root.Children()?.InsertAtTop(&pill_visual)?;
            target.SetRoot(&root)?;

            let mut pill = Self {
                pill_geo,
                pill_clip,
                pill_visual,
                root,
                target,
                last_scale: 0.0,
                last_pill_w_px: -1.0,
            };
            pill.apply_geometry(pill_width_logical, scale);
            Ok(pill)
        }

        fn apply_geometry(&mut self, pill_width_logical: f64, scale: f64) -> u8 {
            let s = if scale > 0.0 && scale.is_finite() {
                scale as f32
            } else {
                1.0
            };
            let inset = BLUR_INSET_LOGICAL;
            let pill_w = ((pill_width_logical as f32) - inset * 2.0).max(1.0) * s;

            let scale_changed = s != self.last_scale;
            let width_changed = pill_w != self.last_pill_w_px;
            if !scale_changed && !width_changed {
                return 0;
            }

            let pill_h = ((MINI_PILL_HEIGHT as f32) - inset * 2.0).max(1.0) * s;
            let mut writes = 0u8;

            if scale_changed {
                let pill_x = (MINI_PAD_X as f32 + inset) * s;
                let pill_y = (MINI_PAD_TOP as f32 + inset) * s;
                let pill_r = pill_h * 0.5;
                let _ = self
                    .pill_visual
                    .SetOffset(Vector3::new(pill_x, pill_y, 0.0));
                let _ = self.pill_geo.SetCornerRadius(Vector2::new(pill_r, pill_r));
                writes += 2;
            }

            let _ = self.pill_visual.SetSize(Vector2::new(pill_w, pill_h));
            let _ = self.pill_geo.SetSize(Vector2::new(pill_w, pill_h));
            writes += 2;

            self.last_scale = s;
            self.last_pill_w_px = pill_w;
            writes
        }
    }

    impl QueueBackdrop {
        fn create(
            shared: &SharedQueueInputs,
            hwnd: HWND,
            pill_width_logical: f64,
            scale: f64,
        ) -> windows_core::Result<Self> {
            enable_host_backdrop_brush(hwnd)?;

            let interop: ICompositorDesktopInterop = shared.compositor.cast()?;
            let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, false)? };
            let root = shared.compositor.CreateContainerVisual()?;
            root.SetOffset(Vector3::new(0.0, 0.0, 0.0))?;

            let queue_visual = shared.compositor.CreateSpriteVisual()?;
            queue_visual.SetBrush(&shared.effect_brush)?;
            let queue_geo = shared.compositor.CreateRoundedRectangleGeometry()?;
            let queue_clip = shared
                .compositor
                .CreateGeometricClipWithGeometry(&queue_geo)?;
            queue_visual.SetClip(&queue_clip)?;
            queue_visual.SetOpacity(0.0)?;
            queue_visual.SetScale(Vector3::new(1.0, 1.0, 1.0))?;
            queue_visual.SetIsVisible(false)?;

            root.Children()?.InsertAtTop(&queue_visual)?;
            target.SetRoot(&root)?;

            let mut queue = Self {
                opacity_prop: shared.opacity_prop.clone(),
                offset_prop: shared.offset_prop.clone(),
                scale_prop: shared.scale_prop.clone(),
                offset_out_anim: None,
                offset_out_key: None,
                queue_geo,
                queue_clip,
                queue_visual,
                root,
                target,
                last_scale: 0.0,
                last_pill_w_px: -1.0,
                last_queue_h_px: 0.0,
                last_side_up: false,
                visible: false,
                target_open: false,
            };
            queue.apply_geometry(pill_width_logical, scale);
            Ok(queue)
        }

        fn sync_center_point(&mut self, side_up: bool) {
            let cp_y = if side_up { self.last_queue_h_px } else { 0.0 };
            let _ = self.queue_visual.SetCenterPoint(Vector3::new(
                self.last_pill_w_px * 0.5,
                cp_y,
                0.0,
            ));
            self.last_side_up = side_up;
        }

        fn apply_geometry(&mut self, pill_width_logical: f64, scale: f64) -> u8 {
            let s = if scale > 0.0 && scale.is_finite() {
                scale as f32
            } else {
                1.0
            };
            let inset = BLUR_INSET_LOGICAL;
            let queue_w = ((pill_width_logical as f32) - inset * 2.0).max(1.0) * s;

            let scale_changed = s != self.last_scale;
            let width_changed = queue_w != self.last_pill_w_px;
            if !scale_changed && !width_changed {
                return 0;
            }

            let queue_h = ((MINI_QUEUE_PANEL_HEIGHT as f32) - inset * 2.0).max(1.0) * s;
            let mut writes = 0u8;

            if scale_changed {
                let queue_x = (MINI_QUEUE_PAD_X as f32 + inset) * s;
                let queue_y = (MINI_QUEUE_PAD_TOP as f32 + inset) * s;
                let queue_r = (MINI_QUEUE_CORNER_RADIUS as f32 - inset).max(0.0) * s;
                let _ = self
                    .queue_visual
                    .SetOffset(Vector3::new(queue_x, queue_y, 0.0));
                let _ = self
                    .queue_geo
                    .SetCornerRadius(Vector2::new(queue_r, queue_r));
                writes += 2;
            }

            let _ = self.queue_visual.SetSize(Vector2::new(queue_w, queue_h));
            let _ = self.queue_geo.SetSize(Vector2::new(queue_w, queue_h));
            writes += 2;

            self.last_scale = s;
            self.last_pill_w_px = queue_w;
            self.last_queue_h_px = queue_h;
            self.sync_center_point(self.last_side_up);
            writes
        }

        fn stop_animations(&self) {
            let _ = self.root.StopAnimation(&self.offset_prop);
            let _ = self.queue_visual.StopAnimation(&self.opacity_prop);
            let _ = self.queue_visual.StopAnimation(&self.scale_prop);
        }

        fn hide_immediately(&mut self) {
            self.stop_animations();
            let _ = self.root.SetOffset(Vector3::new(0.0, 0.0, 0.0));
            let _ = self.queue_visual.SetScale(Vector3::new(1.0, 1.0, 1.0));
            let _ = self.queue_visual.SetOpacity(0.0);
            let _ = self.queue_visual.SetIsVisible(false);
            self.visible = false;
            self.target_open = false;
        }

        fn ensure_offset_out_anim(
            &mut self,
            shared: &SharedCompositor,
            scale: f32,
            side_up: bool,
            closed_dy: f32,
        ) {
            let key = (scale.to_bits(), side_up);
            if self.offset_out_key == Some(key) && self.offset_out_anim.is_some() {
                return;
            }
            if let Some(old) = self.offset_out_anim.take() {
                let _ = old.Close();
            }
            self.offset_out_anim = create_vec3_anim(
                &shared.compositor,
                shared.ease.as_ref(),
                QUEUE_TRANSFORM_OUT_MS,
                Vector3::new(0.0, closed_dy, 0.0),
            );
            self.offset_out_key = Some(key);
        }

        fn animate(
            &mut self,
            shared: &SharedCompositor,
            open: bool,
            side_up: bool,
            reduced_motion: bool,
        ) {
            self.sync_center_point(side_up);
            let s = if self.last_scale > 0.0 {
                self.last_scale
            } else {
                1.0
            };
            let closed_dy = if side_up {
                QUEUE_OFFSET_LOGICAL * s
            } else {
                -QUEUE_OFFSET_LOGICAL * s
            };

            if open {
                if self.visible && self.target_open {
                    // Already open (e.g. side flipped during live drag); CenterPoint is updated.
                    return;
                }
                if reduced_motion {
                    self.stop_animations();
                    let _ = self.root.SetOffset(Vector3::new(0.0, 0.0, 0.0));
                    let _ = self.queue_visual.SetScale(Vector3::new(1.0, 1.0, 1.0));
                    let _ = self.queue_visual.SetOpacity(1.0);
                    let _ = self.queue_visual.SetIsVisible(true);
                    self.visible = true;
                    self.target_open = true;
                    return;
                }

                if !self.visible {
                    // Fresh open from hidden: initialize displaced/scaled/transparent start state
                    // before starting keyframe 1.0 animations so GPU motion matches CSS 1:1.
                    self.stop_animations();
                    let _ = self.root.SetOffset(Vector3::new(0.0, closed_dy, 0.0));
                    let _ = self.queue_visual.SetScale(Vector3::new(
                        QUEUE_SCALE_CLOSED,
                        QUEUE_SCALE_CLOSED,
                        1.0,
                    ));
                    let _ = self.queue_visual.SetOpacity(0.0);
                    let _ = self.queue_visual.SetIsVisible(true);
                }

                if let Some(ref anim) = shared.fade_in_anim {
                    if self
                        .queue_visual
                        .StartAnimation(&self.opacity_prop, anim)
                        .is_err()
                    {
                        let _ = self.queue_visual.SetOpacity(1.0);
                    }
                } else {
                    let _ = self.queue_visual.SetOpacity(1.0);
                }

                if let Some(ref anim) = shared.scale_in_anim {
                    if self
                        .queue_visual
                        .StartAnimation(&self.scale_prop, anim)
                        .is_err()
                    {
                        let _ = self.queue_visual.SetScale(Vector3::new(1.0, 1.0, 1.0));
                    }
                } else {
                    let _ = self.queue_visual.SetScale(Vector3::new(1.0, 1.0, 1.0));
                }

                if let Some(ref anim) = shared.offset_in_anim {
                    if self.root.StartAnimation(&self.offset_prop, anim).is_err() {
                        let _ = self.root.SetOffset(Vector3::new(0.0, 0.0, 0.0));
                    }
                } else {
                    let _ = self.root.SetOffset(Vector3::new(0.0, 0.0, 0.0));
                }

                self.visible = true;
                self.target_open = true;
            } else {
                if !self.visible {
                    self.target_open = false;
                    return;
                }
                if reduced_motion {
                    self.hide_immediately();
                    return;
                }
                if !self.target_open {
                    return;
                }

                self.ensure_offset_out_anim(shared, s, side_up, closed_dy);

                if let Some(ref anim) = shared.fade_out_anim {
                    if self
                        .queue_visual
                        .StartAnimation(&self.opacity_prop, anim)
                        .is_err()
                    {
                        let _ = self.queue_visual.SetOpacity(0.0);
                    }
                } else {
                    let _ = self.queue_visual.SetOpacity(0.0);
                }

                if let Some(ref anim) = shared.scale_out_anim {
                    if self
                        .queue_visual
                        .StartAnimation(&self.scale_prop, anim)
                        .is_err()
                    {
                        let _ = self.queue_visual.SetScale(Vector3::new(
                            QUEUE_SCALE_CLOSED,
                            QUEUE_SCALE_CLOSED,
                            1.0,
                        ));
                    }
                } else {
                    let _ = self.queue_visual.SetScale(Vector3::new(
                        QUEUE_SCALE_CLOSED,
                        QUEUE_SCALE_CLOSED,
                        1.0,
                    ));
                }

                if let Some(ref anim) = self.offset_out_anim {
                    if self.root.StartAnimation(&self.offset_prop, anim).is_err() {
                        let _ = self.root.SetOffset(Vector3::new(0.0, closed_dy, 0.0));
                    }
                } else {
                    let _ = self.root.SetOffset(Vector3::new(0.0, closed_dy, 0.0));
                }

                self.target_open = false;
            }
        }
    }

    /// Attaches the Windows 11 Composition backdrop blur for `mini-player` on the UI thread,
    /// creating the shared `Compositor` + `effect_brush` runtime.
    pub fn attach_pill_on_ui_thread(hwnd: HWND, pill_width_logical: f64, scale: f64) -> bool {
        detach_all_on_ui_thread();
        let epoch = BACKDROP_EPOCH.with(Cell::get);
        match (|| -> windows_core::Result<BackdropRuntime> {
            let shared = create_shared_compositor()?;
            let pill = PillBackdrop::create(&shared, hwnd, pill_width_logical, scale)?;
            Ok(BackdropRuntime {
                queue: None,
                pill: Some(pill),
                shared,
            })
        })() {
            Ok(rt) => {
                if BACKDROP_EPOCH.with(Cell::get) != epoch {
                    drop(rt);
                    return false;
                }
                let mut pending = Some(rt);
                let prev = ACTIVE_BACKDROP.with(|slot| {
                    slot.try_borrow_mut()
                        .ok()
                        .and_then(|mut g| g.replace(pending.take().unwrap()))
                });
                let installed = pending.is_none();
                drop(pending);
                drop(prev);
                installed
            }
            Err(err) => {
                log::debug!("Native mini-player backdrop blur unavailable: {err}");
                false
            }
        }
    }

    /// Attaches a second `DesktopWindowTarget` for `mini-queue` sharing the active `Compositor`
    /// and `effect_brush`. Starts hidden (`opacity = 0, is_visible = false`).
    pub fn attach_queue_on_ui_thread(hwnd: HWND, pill_width_logical: f64, scale: f64) -> bool {
        // Drop any previous queue target outside any RefCell borrow so DWM never sees two targets for the same HWND.
        detach_queue_on_ui_thread();
        let mut epoch = BACKDROP_EPOCH.with(Cell::get);
        let inputs = match ACTIVE_BACKDROP.with(|slot| {
            slot.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|rt| rt.shared.queue_inputs()))
        }) {
            Some(inputs) => inputs,
            None => {
                let shared = match create_shared_compositor() {
                    Ok(shared) => shared,
                    Err(err) => {
                        log::debug!("Native mini-queue backdrop blur unavailable: {err}");
                        return false;
                    }
                };
                let inputs = shared.queue_inputs();
                let mut pending = Some(BackdropRuntime {
                    queue: None,
                    pill: None,
                    shared,
                });
                let (installed_inputs, discard) = ACTIVE_BACKDROP.with(|slot| {
                    let Ok(mut guard) = slot.try_borrow_mut() else {
                        return (None, pending.take());
                    };
                    if let Some(ref existing) = *guard {
                        (Some(existing.shared.queue_inputs()), pending.take())
                    } else if BACKDROP_EPOCH.with(Cell::get) == epoch {
                        *guard = pending.take();
                        (Some(inputs), None)
                    } else {
                        (None, pending.take())
                    }
                });
                drop(pending);
                drop(discard);
                epoch = BACKDROP_EPOCH.with(Cell::get);
                let Some(inputs) = installed_inputs else {
                    return false;
                };
                inputs
            }
        };

        match QueueBackdrop::create(&inputs, hwnd, pill_width_logical, scale) {
            Ok(queue) => {
                if BACKDROP_EPOCH.with(Cell::get) != epoch {
                    drop(queue);
                    return false;
                }
                let mut pending = Some(queue);
                let (installed, prev_queue) = ACTIVE_BACKDROP.with(|slot| {
                    let Ok(mut guard) = slot.try_borrow_mut() else {
                        return (false, None);
                    };
                    if let Some(ref mut rt) = *guard {
                        (true, rt.queue.replace(pending.take().unwrap()))
                    } else {
                        (false, None)
                    }
                });
                drop(pending);
                drop(prev_queue);
                installed
            }
            Err(err) => {
                log::debug!("Native mini-queue target creation failed: {err}");
                false
            }
        }
    }

    /// Updates `mini-player` pill backdrop geometry inline if the calling thread owns the runtime.
    pub fn try_update_pill_on_current_thread(pill_width_logical: f64, scale: f64) -> bool {
        with_active_backdrop_mut(|rt| {
            if let Some(ref mut pill) = rt.pill {
                pill.apply_geometry(pill_width_logical, scale);
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    }

    pub fn update_pill_on_ui_thread(pill_width_logical: f64, scale: f64) {
        let _ = try_update_pill_on_current_thread(pill_width_logical, scale);
    }

    /// Updates `mini-queue` card backdrop geometry inline if the calling thread owns the runtime.
    pub fn try_update_queue_on_current_thread(pill_width_logical: f64, scale: f64) -> bool {
        with_active_backdrop_mut(|rt| {
            if let Some(ref mut queue) = rt.queue {
                queue.apply_geometry(pill_width_logical, scale);
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    }

    pub fn update_queue_on_ui_thread(pill_width_logical: f64, scale: f64) {
        let _ = try_update_queue_on_current_thread(pill_width_logical, scale);
    }

    /// Updates BOTH `pill` and `queue` targets in one UI-thread pass (used during atomic resize).
    pub fn try_update_both_on_current_thread(pill_width_logical: f64, scale: f64) -> bool {
        with_active_backdrop_mut(|rt| {
            let mut handled = false;
            if let Some(ref mut pill) = rt.pill {
                pill.apply_geometry(pill_width_logical, scale);
                handled = true;
            }
            if let Some(ref mut queue) = rt.queue {
                queue.apply_geometry(pill_width_logical, scale);
                handled = true;
            }
            handled
        })
        .unwrap_or(false)
    }

    /// Updates `mini-queue` scale anchor (`CenterPoint`) on live drag side-flip without interrupting opacity.
    pub fn set_queue_side_on_ui_thread(side_up: bool) {
        let _ = with_active_backdrop_mut(|rt| {
            if let Some(ref mut queue) = rt.queue {
                if queue.last_side_up != side_up {
                    queue.sync_center_point(side_up);
                }
            }
        });
    }

    /// Launches fused GPU `Opacity` + `Offset` + `Scale` animation on `mini-queue`'s visual
    /// (or snaps immediately when `reduced_motion == true`).
    pub fn animate_queue_on_ui_thread(open: bool, side_up: bool, reduced_motion: bool) {
        let _ = with_active_backdrop_mut(|rt| {
            if let Some(ref mut queue) = rt.queue {
                queue.animate(&rt.shared, open, side_up, reduced_motion);
            }
        });
    }

    /// Stops all queue animations and immediately hides the queue backdrop (`Opacity = 0`, `IsVisible = false`).
    pub fn hide_queue_on_ui_thread() {
        let _ = with_active_backdrop_mut(|rt| {
            if let Some(ref mut queue) = rt.queue {
                queue.hide_immediately();
            }
        });
    }

    /// Detaches and closes ONLY `mini-queue`'s `DesktopWindowTarget`, keeping `mini-player` intact.
    pub fn detach_queue_on_ui_thread() {
        let prev = ACTIVE_BACKDROP.with(|slot| {
            slot.try_borrow_mut()
                .ok()
                .and_then(|mut guard| guard.as_mut().and_then(|rt| rt.queue.take()))
        });
        drop(prev);
    }

    /// Detaches and closes ALL targets, brushes, animations, and the shared `Compositor` in
    /// deterministic reverse order.
    pub fn detach_all_on_ui_thread() {
        BACKDROP_EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
        let prev = ACTIVE_BACKDROP.with(|slot| {
            slot.try_borrow_mut().ok().and_then(|mut guard| guard.take())
        });
        drop(prev);
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowLongW, SetWindowLongW, GWL_EXSTYLE,
            WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
            WS_POPUP,
        };

        unsafe fn create_test_hwnd(width: i32, height: i32) -> HWND {
            let class = windows_core::w!("STATIC");
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW,
                class,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                width,
                height,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW with WS_EX_NOREDIRECTIONBITMAP")
        }

        #[test]
        fn windows11_dual_target_shared_compositor_pipeline_succeeds_with_up_down_animations() {
            unsafe {
                let pill_hwnd = create_test_hwnd(568, 156);
                let queue_hwnd = create_test_hwnd(568, 352);

                // Attach pill target (creates shared Compositor + effect_brush), then queue target sharing it.
                assert!(attach_pill_on_ui_thread(pill_hwnd, 520.0, 1.25));
                assert!(attach_queue_on_ui_thread(queue_hwnd, 520.0, 1.25));

                ACTIVE_BACKDROP.with(|slot| {
                    let mut guard = slot.borrow_mut();
                    let rt = guard.as_mut().expect("active BackdropRuntime");
                    assert!(rt.pill.is_some());
                    assert!(rt.queue.is_some());

                    let pill = rt.pill.as_mut().unwrap();
                    let queue = rt.queue.as_mut().unwrap();
                    assert!(!queue.visible);
                    assert!(!queue.target_open);
                    assert!(!queue.queue_visual.IsVisible().unwrap());
                    assert_eq!(queue.queue_visual.Opacity().unwrap(), 0.0);

                    // Exact duplicate geometry updates must be zero-write no-ops on BOTH targets.
                    assert_eq!(pill.apply_geometry(520.0, 1.25), 0);
                    assert_eq!(queue.apply_geometry(520.0, 1.25), 0);

                    // Width-only resize writes only sizes (2 COM writes each, skipping offsets & radii).
                    assert_eq!(pill.apply_geometry(600.0, 1.25), 2);
                    assert_eq!(queue.apply_geometry(600.0, 1.25), 2);

                    // DPI scale change writes offsets, radii, and sizes (4 COM writes each).
                    assert_eq!(pill.apply_geometry(600.0, 1.5), 4);
                    assert_eq!(queue.apply_geometry(600.0, 1.5), 4);
                    let expected_w = (600.0_f32 - 1.0) * 1.5;
                    let expected_h = (MINI_QUEUE_PANEL_HEIGHT as f32 - 1.0) * 1.5;
                    assert!((queue.last_pill_w_px - expected_w).abs() < 0.01);
                    assert!((queue.last_queue_h_px - expected_h).abs() < 0.01);

                    // Downward fused Opacity + Offset + Scale open animation: CenterPoint = (w/2, 0, 0).
                    queue.animate(&rt.shared, true, false, false);
                    assert!(queue.visible);
                    assert!(queue.target_open);
                    assert!(!queue.last_side_up);
                    let cp_down = queue.queue_visual.CenterPoint().unwrap();
                    assert!((cp_down.X - expected_w * 0.5).abs() < 0.01);
                    assert_eq!(cp_down.Y, 0.0);

                    // Close downward, then immediately reverse mid-flight back open.
                    queue.animate(&rt.shared, false, false, false);
                    assert!(queue.visible);
                    assert!(!queue.target_open);
                    assert_eq!(queue.offset_out_key, Some((1.5_f32.to_bits(), false)));
                    queue.animate(&rt.shared, true, false, false);
                    assert!(queue.visible);
                    assert!(queue.target_open);

                    // Live drag side-flip to Up while already open updates CenterPoint to (w/2, h, 0) without hiding!
                    queue.animate(&rt.shared, true, true, false);
                    assert!(queue.visible);
                    assert!(queue.target_open);
                    assert!(queue.last_side_up);
                    let cp_up = queue.queue_visual.CenterPoint().unwrap();
                    assert!((cp_up.X - expected_w * 0.5).abs() < 0.01);
                    assert!((cp_up.Y - expected_h).abs() < 0.01);

                    // Close upward (caches Up offset_out_anim), then hide immediately.
                    queue.animate(&rt.shared, false, true, false);
                    assert!(!queue.target_open);
                    assert_eq!(queue.offset_out_key, Some((1.5_f32.to_bits(), true)));
                    queue.hide_immediately();
                    assert!(!queue.visible);
                    assert!(!queue.target_open);
                    assert!(!queue.queue_visual.IsVisible().unwrap());
                    assert_eq!(queue.queue_visual.Opacity().unwrap(), 0.0);

                    // Fresh open Up with reduced_motion snaps straight to Opacity=1, Scale=(1,1,1), Offset=(0,0,0).
                    queue.animate(&rt.shared, true, true, true);
                    assert!(queue.visible);
                    assert!(queue.target_open);
                    assert!(queue.queue_visual.IsVisible().unwrap());
                    assert_eq!(queue.queue_visual.Opacity().unwrap(), 1.0);
                    assert_eq!(
                        queue.queue_visual.Scale().unwrap(),
                        Vector3::new(1.0, 1.0, 1.0)
                    );
                    assert_eq!(queue.root.Offset().unwrap(), Vector3::new(0.0, 0.0, 0.0));

                    // Close with reduced_motion snaps immediately hidden.
                    queue.animate(&rt.shared, false, true, true);
                    assert!(!queue.visible);
                    assert!(!queue.target_open);
                    assert!(!queue.queue_visual.IsVisible().unwrap());
                });

                // Toggle WS_EX_LAYERED | WS_EX_TRANSPARENT click-through on BOTH HWNDs while attached.
                for &hwnd in &[pill_hwnd, queue_hwnd] {
                    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                    assert_ne!(ex & WS_EX_NOREDIRECTIONBITMAP.0, 0);
                    let ct = ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
                    SetWindowLongW(hwnd, GWL_EXSTYLE, ct as i32);
                    let ex_after = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                    assert_ne!(ex_after & WS_EX_NOREDIRECTIONBITMAP.0, 0);
                    assert_ne!(ex_after & WS_EX_TRANSPARENT.0, 0);
                }

                // Public UI-thread wrappers + independent queue detach + re-attach + full reverse-order teardown.
                assert!(try_update_both_on_current_thread(520.0, 1.0));
                animate_queue_on_ui_thread(true, true, false);
                set_queue_side_on_ui_thread(false);
                hide_queue_on_ui_thread();

                detach_queue_on_ui_thread();
                assert!(try_update_pill_on_current_thread(520.0, 1.0));
                assert!(!try_update_queue_on_current_thread(520.0, 1.0));

                assert!(attach_queue_on_ui_thread(queue_hwnd, 520.0, 1.0));
                assert!(try_update_queue_on_current_thread(520.0, 1.0));

                detach_all_on_ui_thread();
                assert!(!try_update_pill_on_current_thread(520.0, 1.0));
                assert!(!try_update_queue_on_current_thread(520.0, 1.0));
                assert!(!try_update_both_on_current_thread(520.0, 1.0));

                // Second full attach/detach cycle confirms clean COM/DesktopWindowTarget release.
                assert!(attach_pill_on_ui_thread(pill_hwnd, 520.0, 1.0));
                assert!(attach_queue_on_ui_thread(queue_hwnd, 520.0, 1.0));
                detach_all_on_ui_thread();

                let _ = DestroyWindow(queue_hwnd);
                let _ = DestroyWindow(pill_hwnd);
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{
    animate_queue_on_ui_thread, attach_pill_on_ui_thread, attach_queue_on_ui_thread,
    detach_all_on_ui_thread, detach_queue_on_ui_thread, hide_queue_on_ui_thread,
    set_queue_side_on_ui_thread, try_update_both_on_current_thread,
    try_update_queue_on_current_thread, update_pill_on_ui_thread, update_queue_on_ui_thread,
};
