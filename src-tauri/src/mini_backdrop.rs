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
    /// Pure-opacity choreography for `PillBackdrop`:
    /// - Enter waits `PILL_FADE_IN_DELAY_MS` (after `MiniApp` already confirmed 2 visible `.shell`
    ///   frames) and uses a gentle zero-slope ease-in-out curve so WinRT Gaussian blur NEVER leads
    ///   WebView2's tinted glass UI.
    /// - Exit dissolves faster (`140ms` vs CSS `.shell`'s `180ms`) with 0ms delay so bare blur
    ///   NEVER lingers on screen after the pill UI fades away.
    const PILL_FADE_IN_DELAY_MS: i64 = 16;
    const PILL_FADE_IN_MS: i64 = 180;
    const PILL_FADE_OUT_MS: i64 = 140;
    const QUEUE_FADE_IN_MS: i64 = 180;
    const QUEUE_FADE_OUT_MS: i64 = 150;
    const QUEUE_TRANSFORM_IN_MS: i64 = 240;
    const QUEUE_TRANSFORM_OUT_MS: i64 = 180;
    const QUEUE_OFFSET_LOGICAL: f32 = 8.0;
    const QUEUE_SCALE_CLOSED: f32 = 0.975;

    macro_rules! impl_single_source_d2d1_effect {
        ($impl_ty:ident, $clsid:expr, $prop_count:expr, |$self:ident, $idx:ident| $get_prop:block) => {
            impl IGraphicsEffectSource_Impl for $impl_ty {}

            impl IGraphicsEffect_Impl for $impl_ty {
                fn Name(&self) -> windows_core::Result<HSTRING> {
                    Ok(self.name.clone())
                }
                fn SetName(&self, _name: &HSTRING) -> windows_core::Result<()> {
                    Ok(())
                }
            }

            impl IGraphicsEffectD2D1Interop_Impl for $impl_ty {
                fn GetEffectId(&self) -> windows_core::Result<GUID> {
                    Ok($clsid)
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
                    Ok($prop_count)
                }
                fn GetProperty(&$self, $idx: u32) -> windows_core::Result<IPropertyValue> {
                    $get_prop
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
        };
    }

    #[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
    struct GaussianBlurEffect {
        name: HSTRING,
        source: IGraphicsEffectSource,
        std_dev: f32,
    }

    impl_single_source_d2d1_effect!(GaussianBlurEffect_Impl, CLSID_D2D1GaussianBlur, 3, |self, index| {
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
    });

    #[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
    struct SaturationEffect {
        name: HSTRING,
        source: IGraphicsEffectSource,
        saturation: f32,
    }

    impl_single_source_d2d1_effect!(SaturationEffect_Impl, CLSID_D2D1Saturation, 1, |self, index| {
        if index == 0 {
            // D2D1_SATURATION_PROP_SATURATION = 0
            PropertyValue::CreateSingle(self.saturation)?.cast()
        } else {
            Err(E_INVALIDARG.into())
        }
    });

    struct SharedCompositor {
        opacity_prop: HSTRING,
        offset_prop: HSTRING,
        scale_prop: HSTRING,
        ease: Option<CubicBezierEasingFunction>,
        pill_in_ease: Option<CubicBezierEasingFunction>,
        pill_out_ease: Option<CubicBezierEasingFunction>,
        pill_fade_in_anim: Option<ScalarKeyFrameAnimation>,
        pill_fade_out_anim: Option<ScalarKeyFrameAnimation>,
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
            for anim in [
                &self.pill_fade_in_anim,
                &self.pill_fade_out_anim,
                &self.fade_in_anim,
                &self.fade_out_anim,
            ]
            .into_iter()
            .flatten()
            {
                let _ = anim.Close();
            }
            for anim in [
                &self.scale_in_anim,
                &self.scale_out_anim,
                &self.offset_in_anim,
            ]
            .into_iter()
            .flatten()
            {
                let _ = anim.Close();
            }
            for ease in [&self.ease, &self.pill_in_ease, &self.pill_out_ease]
                .into_iter()
                .flatten()
            {
                let _ = ease.Close();
            }
            let _ = self.effect_brush.Close();
            let _ = self.host_backdrop.Close();
            let _ = self.compositor.Close();
        }
    }

    struct BackdropVisualCore {
        geo: CompositionRoundedRectangleGeometry,
        clip: CompositionGeometricClip,
        visual: SpriteVisual,
        root: ContainerVisual,
        target: DesktopWindowTarget,
    }

    impl BackdropVisualCore {
        fn create(
            compositor: &Compositor,
            effect_brush: &CompositionEffectBrush,
            hwnd: HWND,
            configure: impl FnOnce(&ContainerVisual, &SpriteVisual) -> windows_core::Result<()>,
        ) -> windows_core::Result<Self> {
            enable_host_backdrop_brush(hwnd)?;
            let interop: ICompositorDesktopInterop = compositor.cast()?;
            // `isTopmost = false` places the blurred backdrop visual strictly underneath the
            // WebView2 child HWND (`Chrome_WidgetWin_0`), so CSS tint, text, and shadows paint on top.
            let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, false)? };
            let root = compositor.CreateContainerVisual()?;
            let visual = compositor.CreateSpriteVisual()?;
            visual.SetBrush(effect_brush)?;
            let geo = compositor.CreateRoundedRectangleGeometry()?;
            let clip = compositor.CreateGeometricClipWithGeometry(&geo)?;
            visual.SetClip(&clip)?;
            configure(&root, &visual)?;
            root.Children()?.InsertAtTop(&visual)?;
            target.SetRoot(&root)?;
            Ok(Self {
                geo,
                clip,
                visual,
                root,
                target,
            })
        }
    }

    impl Drop for BackdropVisualCore {
        fn drop(&mut self) {
            let _ = self.visual.SetClip(None);
            let _ = self.visual.SetBrush(None);
            if let Ok(children) = self.root.Children() {
                let _ = children.RemoveAll();
            }
            let _ = self.target.SetRoot(None);
            let _ = self.clip.Close();
            let _ = self.geo.Close();
            let _ = self.visual.Close();
            let _ = self.root.Close();
            let _ = self.target.Close();
        }
    }

    struct PillBackdrop {
        opacity_prop: HSTRING,
        core: BackdropVisualCore,
        last_scale: f32,
        last_pill_w_px: f32,
        last_pill_h_px: f32,
        visible: bool,
        target_open: bool,
    }

    impl Drop for PillBackdrop {
        fn drop(&mut self) {
            self.stop_animations();
        }
    }

    struct QueueBackdrop {
        opacity_prop: HSTRING,
        offset_prop: HSTRING,
        scale_prop: HSTRING,
        offset_out_anim: Option<Vector3KeyFrameAnimation>,
        offset_out_key: Option<(u32, bool)>,
        core: BackdropVisualCore,
        last_scale: f32,
        last_pill_w_px: f32,
        last_queue_h_px: f32,
        last_side_up: bool,
        visible: bool,
        target_open: bool,
    }

    impl Drop for QueueBackdrop {
        fn drop(&mut self) {
            self.stop_animations();
            if let Some(ref anim) = self.offset_out_anim {
                let _ = anim.Close();
            }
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
        static QUEUE_EPOCH: Cell<u64> = const { Cell::new(0) };
    }

    // Even after the last backdrop is reclaimed, an owned DQTYPE_THREAD_CURRENT
    // queue must finish shutting down while the UI thread still pumps messages.
    pub(crate) fn drain_before_exit(
        app: &tauri::AppHandle,
        code: Option<i32>,
        api: &tauri::ExitRequestApi,
    ) {
        let Some(controller) = DISPATCHER_QUEUE.with(|slot| slot.take()) else {
            return;
        };
        detach_all_on_ui_thread();
        let Ok(shutdown) = controller.ShutdownQueueAsync() else {
            return;
        };
        api.prevent_exit();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(err) = shutdown.await {
                log::warn!("Mini dispatcher shutdown failed: {err}");
            }
            app.exit(code.unwrap_or(0));
        });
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
        let q_epoch = QUEUE_EPOCH.with(Cell::get);
        let mut rt = ACTIVE_BACKDROP.with(|slot| {
            slot.try_borrow_mut().ok().and_then(|mut g| g.take())
        })?;
        let res = f(&mut rt);
        if BACKDROP_EPOCH.with(Cell::get) == epoch {
            if QUEUE_EPOCH.with(Cell::get) != q_epoch {
                drop(rt.queue.take());
            }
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

    macro_rules! create_kf_anim {
        ($compositor:expr, $ctor:ident, $ease:expr, $dur_ms:expr, $target:expr) => {{
            (|| -> windows_core::Result<_> {
                let anim = $compositor.$ctor()?;
                anim.SetDuration(TimeSpan {
                    Duration: $dur_ms * TICKS_PER_MS,
                })?;
                if let Some(ease) = $ease {
                    anim.InsertKeyFrameWithEasingFunction(1.0, $target, ease)?;
                } else {
                    anim.InsertKeyFrame(1.0, $target)?;
                }
                Ok(anim)
            })()
            .ok()
        }};
    }

    fn create_vec3_anim(
        compositor: &Compositor,
        ease: Option<&CubicBezierEasingFunction>,
        dur_ms: i64,
        target: Vector3,
    ) -> Option<Vector3KeyFrameAnimation> {
        create_kf_anim!(compositor, CreateVector3KeyFrameAnimation, ease, dur_ms, target)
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
        let pill_in_ease = compositor
            .CreateCubicBezierEasingFunction(Vector2::new(0.42, 0.0), Vector2::new(0.20, 1.0))
            .ok();
        let pill_out_ease = compositor
            .CreateCubicBezierEasingFunction(Vector2::new(0.22, 1.0), Vector2::new(0.36, 1.0))
            .ok();
        let pill_fade_in_anim = (|| -> windows_core::Result<_> {
            let anim = compositor.CreateScalarKeyFrameAnimation()?;
            anim.SetDelayTime(TimeSpan {
                Duration: PILL_FADE_IN_DELAY_MS * TICKS_PER_MS,
            })?;
            anim.SetDuration(TimeSpan {
                Duration: PILL_FADE_IN_MS * TICKS_PER_MS,
            })?;
            if let Some(ref e) = pill_in_ease {
                anim.InsertKeyFrameWithEasingFunction(1.0, 1.0, e)?;
            } else {
                anim.InsertKeyFrame(1.0, 1.0)?;
            }
            Ok(anim)
        })()
        .ok();
        let pill_fade_out_anim = create_kf_anim!(
            compositor,
            CreateScalarKeyFrameAnimation,
            pill_out_ease.as_ref(),
            PILL_FADE_OUT_MS,
            0.0
        );
        let fade_in_anim = create_kf_anim!(
            compositor,
            CreateScalarKeyFrameAnimation,
            ease.as_ref(),
            QUEUE_FADE_IN_MS,
            1.0
        );
        let fade_out_anim = create_kf_anim!(
            compositor,
            CreateScalarKeyFrameAnimation,
            ease.as_ref(),
            QUEUE_FADE_OUT_MS,
            0.0
        );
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
            pill_in_ease,
            pill_out_ease,
            pill_fade_in_anim,
            pill_fade_out_anim,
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

    #[allow(clippy::too_many_arguments)]
    fn apply_rounded_geometry(
        core: &BackdropVisualCore,
        last_scale: &mut f32,
        last_w_px: &mut f32,
        width_logical: f64,
        height_logical: f64,
        pad_x: f64,
        pad_top: f64,
        corner_radius_logical: Option<f64>,
        scale: f64,
    ) -> (u8, Option<f32>) {
        let s = crate::suspend::sanitize_scale_f32(scale);
        let w_logical = if width_logical.is_finite() {
            width_logical as f32
        } else {
            crate::window_mode::MINI_PILL_WIDTH_DEFAULT as f32
        };
        let inset = BLUR_INSET_LOGICAL;
        let w_px = (w_logical - inset * 2.0).max(1.0) * s;

        let scale_changed = s != *last_scale;
        let width_changed = w_px != *last_w_px;
        if !scale_changed && !width_changed {
            return (0, None);
        }

        let h_px = ((height_logical as f32) - inset * 2.0).max(1.0) * s;
        let mut writes = 0u8;

        if scale_changed {
            let x_px = (pad_x as f32 + inset) * s;
            let y_px = (pad_top as f32 + inset) * s;
            let r_px = match corner_radius_logical {
                Some(r) => (r as f32 - inset).max(0.0) * s,
                None => h_px * 0.5,
            };
            let _ = core.visual.SetOffset(Vector3::new(x_px, y_px, 0.0));
            let _ = core.geo.SetCornerRadius(Vector2::new(r_px, r_px));
            writes += 2;
        }

        let _ = core.visual.SetSize(Vector2::new(w_px, h_px));
        let _ = core.geo.SetSize(Vector2::new(w_px, h_px));
        writes += 2;

        *last_scale = s;
        *last_w_px = w_px;
        (writes, Some(h_px))
    }

    #[inline]
    fn start_anim_or<A>(
        anim: Option<&A>,
        start: impl FnOnce(&A) -> windows_core::Result<()>,
        fallback: impl FnOnce(),
    ) {
        if anim.is_none_or(|a| start(a).is_err()) {
            fallback();
        }
    }

    impl PillBackdrop {
        fn create(
            shared: &SharedCompositor,
            hwnd: HWND,
            pill_width_logical: f64,
            scale: f64,
        ) -> windows_core::Result<Self> {
            let core = BackdropVisualCore::create(
                &shared.compositor,
                &shared.effect_brush,
                hwnd,
                |root, visual| {
                    // Start completely hidden until WebView2 presents its first live frame,
                    // preventing the bare Gaussian-blur pill from flashing ahead of UI content.
                    root.SetOffset(Vector3::new(0.0, 0.0, 0.0))?;
                    visual.SetOpacity(0.0)?;
                    visual.SetScale(Vector3::new(1.0, 1.0, 1.0))?;
                    visual.SetIsVisible(false)
                },
            )?;
            let mut pill = Self {
                opacity_prop: shared.opacity_prop.clone(),
                core,
                last_scale: 0.0,
                last_pill_w_px: -1.0,
                last_pill_h_px: 0.0,
                visible: false,
                target_open: false,
            };
            pill.apply_geometry(pill_width_logical, scale);
            Ok(pill)
        }

        fn apply_geometry(&mut self, pill_width_logical: f64, scale: f64) -> u8 {
            let (writes, h_px) = apply_rounded_geometry(
                &self.core,
                &mut self.last_scale,
                &mut self.last_pill_w_px,
                pill_width_logical,
                MINI_PILL_HEIGHT,
                MINI_PAD_X,
                MINI_PAD_TOP,
                None,
                scale,
            );
            if let Some(pill_h) = h_px {
                self.last_pill_h_px = pill_h;
            }
            writes
        }

        fn stop_animations(&self) {
            let _ = self.core.visual.StopAnimation(&self.opacity_prop);
        }

        fn set_visual_state(&self, opacity: f32, visible: bool) {
            let _ = self.core.root.SetOffset(Vector3::new(0.0, 0.0, 0.0));
            let _ = self.core.visual.SetScale(Vector3::new(1.0, 1.0, 1.0));
            let _ = self.core.visual.SetOpacity(opacity);
            let _ = self.core.visual.SetIsVisible(visible);
        }

        fn hide_immediately(&mut self) {
            self.stop_animations();
            self.set_visual_state(0.0, false);
            self.visible = false;
            self.target_open = false;
        }

        fn animate(&mut self, shared: &SharedCompositor, open: bool, reduced_motion: bool) {
            if open {
                if self.visible && self.target_open {
                    return;
                }
                if reduced_motion {
                    self.stop_animations();
                    self.set_visual_state(1.0, true);
                    self.visible = true;
                    self.target_open = true;
                    return;
                }
                if !self.visible {
                    self.stop_animations();
                    self.set_visual_state(0.0, true);
                }
                start_anim_or(
                    shared.pill_fade_in_anim.as_ref(),
                    |a| self.core.visual.StartAnimation(&self.opacity_prop, a),
                    || {
                        let _ = self.core.visual.SetOpacity(1.0);
                    },
                );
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
                start_anim_or(
                    shared.pill_fade_out_anim.as_ref(),
                    |a| self.core.visual.StartAnimation(&self.opacity_prop, a),
                    || {
                        let _ = self.core.visual.SetOpacity(0.0);
                    },
                );
                self.target_open = false;
            }
        }
    }

    impl QueueBackdrop {
        fn create(
            shared: &SharedQueueInputs,
            hwnd: HWND,
            pill_width_logical: f64,
            scale: f64,
        ) -> windows_core::Result<Self> {
            let core = BackdropVisualCore::create(
                &shared.compositor,
                &shared.effect_brush,
                hwnd,
                |root, visual| {
                    root.SetOffset(Vector3::new(0.0, 0.0, 0.0))?;
                    visual.SetOpacity(0.0)?;
                    visual.SetScale(Vector3::new(1.0, 1.0, 1.0))?;
                    visual.SetIsVisible(false)
                },
            )?;
            let mut queue = Self {
                opacity_prop: shared.opacity_prop.clone(),
                offset_prop: shared.offset_prop.clone(),
                scale_prop: shared.scale_prop.clone(),
                offset_out_anim: None,
                offset_out_key: None,
                core,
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
            let _ = self.core.visual.SetCenterPoint(Vector3::new(
                self.last_pill_w_px * 0.5,
                cp_y,
                0.0,
            ));
            self.last_side_up = side_up;
        }

        fn apply_geometry(&mut self, pill_width_logical: f64, scale: f64) -> u8 {
            let (writes, h_px) = apply_rounded_geometry(
                &self.core,
                &mut self.last_scale,
                &mut self.last_pill_w_px,
                pill_width_logical,
                MINI_QUEUE_PANEL_HEIGHT,
                MINI_QUEUE_PAD_X,
                MINI_QUEUE_PAD_TOP,
                Some(MINI_QUEUE_CORNER_RADIUS),
                scale,
            );
            if let Some(queue_h) = h_px {
                self.last_queue_h_px = queue_h;
                self.sync_center_point(self.last_side_up);
            }
            writes
        }

        fn stop_animations(&self) {
            let _ = self.core.root.StopAnimation(&self.offset_prop);
            let _ = self.core.visual.StopAnimation(&self.opacity_prop);
            let _ = self.core.visual.StopAnimation(&self.scale_prop);
        }

        fn set_visual_state(&self, offset_y: f32, scale: f32, opacity: f32, visible: bool) {
            let _ = self.core.root.SetOffset(Vector3::new(0.0, offset_y, 0.0));
            let _ = self.core.visual.SetScale(Vector3::new(scale, scale, 1.0));
            let _ = self.core.visual.SetOpacity(opacity);
            let _ = self.core.visual.SetIsVisible(visible);
        }

        fn hide_immediately(&mut self) {
            self.stop_animations();
            self.set_visual_state(0.0, 1.0, 0.0, false);
            self.visible = false;
            self.target_open = false;
        }

        /// Forces DWM to compile & allocate the `HostBackdropBrush` Gaussian blur pipeline on GPU
        /// behind `DWMWA_CLOAK = TRUE` while `mini-queue` is still closed (`!visible && !target_open`),
        /// then parks cleanly hidden when `active == false`. Safe no-op if an open animation started.
        fn prime_blur(&mut self, active: bool) {
            if self.visible || self.target_open {
                return;
            }
            if active {
                self.stop_animations();
                self.set_visual_state(0.0, 1.0, 0.01, true);
            } else {
                self.hide_immediately();
            }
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
            let s = if self.last_scale.is_finite() && (0.25..=16.0).contains(&self.last_scale) {
                self.last_scale
            } else {
                1.0
            };
            let closed_dy = if side_up { QUEUE_OFFSET_LOGICAL * s } else { -QUEUE_OFFSET_LOGICAL * s };

            if open {
                if self.visible && self.target_open {
                    return;
                }
                if reduced_motion {
                    self.stop_animations();
                    self.set_visual_state(0.0, 1.0, 1.0, true);
                    self.visible = true;
                    self.target_open = true;
                    return;
                }
                if !self.visible {
                    self.stop_animations();
                    self.set_visual_state(closed_dy, QUEUE_SCALE_CLOSED, 0.0, true);
                }
                start_anim_or(shared.fade_in_anim.as_ref(), |a| self.core.visual.StartAnimation(&self.opacity_prop, a), || { let _ = self.core.visual.SetOpacity(1.0); });
                start_anim_or(shared.scale_in_anim.as_ref(), |a| self.core.visual.StartAnimation(&self.scale_prop, a), || { let _ = self.core.visual.SetScale(Vector3::new(1.0, 1.0, 1.0)); });
                start_anim_or(shared.offset_in_anim.as_ref(), |a| self.core.root.StartAnimation(&self.offset_prop, a), || { let _ = self.core.root.SetOffset(Vector3::new(0.0, 0.0, 0.0)); });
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
                start_anim_or(shared.fade_out_anim.as_ref(), |a| self.core.visual.StartAnimation(&self.opacity_prop, a), || { let _ = self.core.visual.SetOpacity(0.0); });
                start_anim_or(shared.scale_out_anim.as_ref(), |a| self.core.visual.StartAnimation(&self.scale_prop, a), || { let _ = self.core.visual.SetScale(Vector3::new(QUEUE_SCALE_CLOSED, QUEUE_SCALE_CLOSED, 1.0)); });
                start_anim_or(self.offset_out_anim.as_ref(), |a| self.core.root.StartAnimation(&self.offset_prop, a), || { let _ = self.core.root.SetOffset(Vector3::new(0.0, closed_dy, 0.0)); });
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
        let q_epoch = QUEUE_EPOCH.with(Cell::get);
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
                    } else if BACKDROP_EPOCH.with(Cell::get) == epoch
                        && QUEUE_EPOCH.with(Cell::get) == q_epoch
                    {
                        *guard = pending.take();
                        (Some(inputs), None)
                    } else {
                        (None, pending.take())
                    }
                });
                drop(pending);
                drop(discard);
                epoch = BACKDROP_EPOCH.with(Cell::get);
                if QUEUE_EPOCH.with(Cell::get) != q_epoch {
                    return false;
                }
                let Some(inputs) = installed_inputs else {
                    return false;
                };
                inputs
            }
        };

        match QueueBackdrop::create(&inputs, hwnd, pill_width_logical, scale) {
            Ok(queue) => {
                if BACKDROP_EPOCH.with(Cell::get) != epoch
                    || QUEUE_EPOCH.with(Cell::get) != q_epoch
                {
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
            rt.pill.as_mut().is_some_and(|p| {
                p.apply_geometry(pill_width_logical, scale);
                true
            })
        })
        .unwrap_or(false)
    }

    pub fn update_pill_on_ui_thread(pill_width_logical: f64, scale: f64) {
        let _ = try_update_pill_on_current_thread(pill_width_logical, scale);
    }

    /// Updates `mini-queue` card backdrop geometry inline if the calling thread owns the runtime.
    pub fn try_update_queue_on_current_thread(pill_width_logical: f64, scale: f64) -> bool {
        with_active_backdrop_mut(|rt| {
            rt.queue.as_mut().is_some_and(|q| {
                q.apply_geometry(pill_width_logical, scale);
                true
            })
        })
        .unwrap_or(false)
    }

    pub fn update_queue_on_ui_thread(pill_width_logical: f64, scale: f64) {
        let _ = try_update_queue_on_current_thread(pill_width_logical, scale);
    }

    /// Updates BOTH `pill` and `queue` targets in one UI-thread pass (used during atomic resize).
    pub fn try_update_both_on_current_thread(pill_width_logical: f64, scale: f64) -> bool {
        with_active_backdrop_mut(|rt| {
            let p = rt.pill.as_mut().is_some_and(|p| {
                p.apply_geometry(pill_width_logical, scale);
                true
            });
            let q = rt.queue.as_mut().is_some_and(|q| {
                q.apply_geometry(pill_width_logical, scale);
                true
            });
            p || q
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

    /// Launches pure-opacity GPU animation on `mini-player`'s pill visual (or snaps immediately
    /// when `reduced_motion == true`), staying pixel-locked to `.shell` with zero bare-blur lead.
    pub fn animate_pill_on_ui_thread(open: bool, reduced_motion: bool) {
        let _ = with_active_backdrop_mut(|rt| {
            if let Some(ref mut pill) = rt.pill {
                pill.animate(&rt.shared, open, reduced_motion);
            }
        });
    }

    /// Stops pill animations and immediately hides the pill backdrop (`Opacity = 0`, `IsVisible = false`).
    pub fn hide_pill_on_ui_thread() {
        let _ = with_active_backdrop_mut(|rt| {
            if let Some(ref mut pill) = rt.pill {
                pill.hide_immediately();
            }
        });
    }

    /// Arms or clears cloaked GPU `HostBackdropBrush` pre-warming on `mini-queue` while closed.
    pub fn prime_queue_on_ui_thread(active: bool) {
        let _ = with_active_backdrop_mut(|rt| {
            if let Some(ref mut queue) = rt.queue {
                queue.prime_blur(active);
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
        QUEUE_EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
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
        QUEUE_EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
        let prev = ACTIVE_BACKDROP.with(|slot| {
            slot.try_borrow_mut().ok().and_then(|mut guard| guard.take())
        });
        drop(prev);
    }

    #[cfg(test)]
    pub(crate) fn queue_epoch_for_test() -> u64 {
        QUEUE_EPOCH.with(Cell::get)
    }

    #[cfg(test)]
    pub(crate) fn backdrop_epoch_for_test() -> u64 {
        BACKDROP_EPOCH.with(Cell::get)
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
                    // Both pill and queue backdrops MUST start completely hidden so bare Gaussian
                    // blur never flashes ahead of WebView2's first rendered frame.
                    assert!(!pill.visible);
                    assert!(!pill.target_open);
                    assert!(!pill.core.visual.IsVisible().unwrap());
                    assert_eq!(pill.core.visual.Opacity().unwrap(), 0.0);
                    assert!(!queue.visible);
                    assert!(!queue.target_open);
                    assert!(!queue.core.visual.IsVisible().unwrap());
                    assert_eq!(queue.core.visual.Opacity().unwrap(), 0.0);

                    // Exact duplicate geometry updates must be zero-write no-ops on BOTH targets.
                    assert_eq!(pill.apply_geometry(520.0, 1.25), 0);
                    assert_eq!(queue.apply_geometry(520.0, 1.25), 0);

                    // BE-15: subnormal / extreme scales fall back cleanly to 1.0 without 0 or Inf!
                    assert_eq!(pill.apply_geometry(520.0, 1e-45), 4);
                    assert_eq!(pill.last_scale, 1.0);
                    assert_eq!(pill.apply_geometry(520.0, 1e300), 0);
                    assert_eq!(pill.apply_geometry(520.0, 1.25), 4);

                    // Width-only resize writes only sizes (2 COM writes each, skipping offsets & radii).
                    assert_eq!(pill.apply_geometry(600.0, 1.25), 2);
                    assert_eq!(queue.apply_geometry(600.0, 1.25), 2);

                    // DPI scale change writes offsets, radii, and sizes (4 COM writes each).
                    assert_eq!(pill.apply_geometry(600.0, 1.5), 4);
                    assert_eq!(queue.apply_geometry(600.0, 1.5), 4);
                    let expected_w = (600.0_f32 - 1.0) * 1.5;
                    let expected_pill_h = (MINI_PILL_HEIGHT as f32 - 1.0) * 1.5;
                    let expected_h = (MINI_QUEUE_PANEL_HEIGHT as f32 - 1.0) * 1.5;
                    assert!((pill.last_pill_w_px - expected_w).abs() < 0.01);
                    assert!((pill.last_pill_h_px - expected_pill_h).abs() < 0.01);
                    assert!((queue.last_pill_w_px - expected_w).abs() < 0.01);
                    assert!((queue.last_queue_h_px - expected_h).abs() < 0.01);

                    // Verify pure-opacity delayed/ease-in-out pill animation timings so WinRT blur
                    // never leads WebView2 on enter and always finishes before WebView2 on exit.
                    let fade_in_anim = rt.shared.pill_fade_in_anim.as_ref().expect("pill_fade_in_anim");
                    assert_eq!(
                        fade_in_anim.DelayTime().unwrap().Duration,
                        PILL_FADE_IN_DELAY_MS * TICKS_PER_MS
                    );
                    assert_eq!(
                        fade_in_anim.Duration().unwrap().Duration,
                        PILL_FADE_IN_MS * TICKS_PER_MS
                    );
                    let fade_out_anim = rt.shared.pill_fade_out_anim.as_ref().expect("pill_fade_out_anim");
                    assert_eq!(fade_out_anim.DelayTime().unwrap().Duration, 0);
                    assert_eq!(
                        fade_out_anim.Duration().unwrap().Duration,
                        PILL_FADE_OUT_MS * TICKS_PER_MS
                    );

                    // Pure-opacity open/close on pill backdrop keeps Offset=(0,0,0) and Scale=(1,1,1) locked.
                    pill.animate(&rt.shared, true, false);
                    assert!(pill.visible);
                    assert!(pill.target_open);
                    assert_eq!(pill.core.root.Offset().unwrap(), Vector3::new(0.0, 0.0, 0.0));
                    assert_eq!(
                        pill.core.visual.Scale().unwrap(),
                        Vector3::new(1.0, 1.0, 1.0)
                    );

                    pill.animate(&rt.shared, false, false);
                    assert!(pill.visible);
                    assert!(!pill.target_open);
                    assert_eq!(pill.core.root.Offset().unwrap(), Vector3::new(0.0, 0.0, 0.0));
                    assert_eq!(
                        pill.core.visual.Scale().unwrap(),
                        Vector3::new(1.0, 1.0, 1.0)
                    );

                    pill.animate(&rt.shared, true, true);
                    assert!(pill.visible);
                    assert!(pill.target_open);
                    assert!(pill.core.visual.IsVisible().unwrap());
                    assert_eq!(pill.core.visual.Opacity().unwrap(), 1.0);

                    pill.animate(&rt.shared, false, true);
                    assert!(!pill.visible);
                    assert!(!pill.target_open);
                    assert!(!pill.core.visual.IsVisible().unwrap());
                    assert_eq!(pill.core.visual.Opacity().unwrap(), 0.0);

                    // Downward fused Opacity + Offset + Scale open animation: CenterPoint = (w/2, 0, 0).
                    queue.animate(&rt.shared, true, false, false);
                    assert!(queue.visible);
                    assert!(queue.target_open);
                    assert!(!queue.last_side_up);
                    let cp_down = queue.core.visual.CenterPoint().unwrap();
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
                    let cp_up = queue.core.visual.CenterPoint().unwrap();
                    assert!((cp_up.X - expected_w * 0.5).abs() < 0.01);
                    assert!((cp_up.Y - expected_h).abs() < 0.01);

                    // Close upward (caches Up offset_out_anim), then hide immediately.
                    queue.animate(&rt.shared, false, true, false);
                    assert!(!queue.target_open);
                    assert_eq!(queue.offset_out_key, Some((1.5_f32.to_bits(), true)));
                    queue.hide_immediately();
                    assert!(!queue.visible);
                    assert!(!queue.target_open);
                    assert!(!queue.core.visual.IsVisible().unwrap());
                    assert_eq!(queue.core.visual.Opacity().unwrap(), 0.0);

                    // Fresh open Up with reduced_motion snaps straight to Opacity=1, Scale=(1,1,1), Offset=(0,0,0).
                    queue.animate(&rt.shared, true, true, true);
                    assert!(queue.visible);
                    assert!(queue.target_open);
                    assert!(queue.core.visual.IsVisible().unwrap());
                    assert_eq!(queue.core.visual.Opacity().unwrap(), 1.0);
                    assert_eq!(
                        queue.core.visual.Scale().unwrap(),
                        Vector3::new(1.0, 1.0, 1.0)
                    );
                    assert_eq!(queue.core.root.Offset().unwrap(), Vector3::new(0.0, 0.0, 0.0));

                    // Close with reduced_motion snaps immediately hidden.
                    queue.animate(&rt.shared, false, true, true);
                    assert!(!queue.visible);
                    assert!(!queue.target_open);
                    assert!(!queue.core.visual.IsVisible().unwrap());

                    // Cloaked GPU blur pre-warm toggles visual visibility without marking queue open,
                    // and is a safe no-op once an open animation starts.
                    queue.prime_blur(true);
                    assert!(!queue.visible);
                    assert!(!queue.target_open);
                    assert!(queue.core.visual.IsVisible().unwrap());
                    assert!((queue.core.visual.Opacity().unwrap() - 0.01).abs() < 1e-4);
                    queue.prime_blur(false);
                    assert!(!queue.core.visual.IsVisible().unwrap());
                    assert_eq!(queue.core.visual.Opacity().unwrap(), 0.0);

                    queue.animate(&rt.shared, true, false, false);
                    queue.prime_blur(false);
                    assert!(queue.visible && queue.target_open);
                    queue.hide_immediately();
                });

                // Toggle DWMWA_CLOAK + WS_EX_LAYERED | WS_EX_TRANSPARENT click-through while attached.
                assert!(crate::suspend::set_hwnd_cloaked(pill_hwnd, true));
                assert!(crate::suspend::set_hwnd_cloaked(pill_hwnd, false));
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
                animate_pill_on_ui_thread(true, false);
                hide_pill_on_ui_thread();
                animate_pill_on_ui_thread(false, true);
                prime_queue_on_ui_thread(true);
                prime_queue_on_ui_thread(false);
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
    animate_pill_on_ui_thread, animate_queue_on_ui_thread, attach_pill_on_ui_thread,
    attach_queue_on_ui_thread, detach_all_on_ui_thread, detach_queue_on_ui_thread,
    hide_pill_on_ui_thread, hide_queue_on_ui_thread, prime_queue_on_ui_thread,
    set_queue_side_on_ui_thread, try_update_both_on_current_thread,
    try_update_queue_on_current_thread, update_pill_on_ui_thread, update_queue_on_ui_thread,
};

#[cfg(windows)]
pub(crate) use imp::drain_before_exit;

#[cfg(all(windows, test))]
pub(crate) use imp::{backdrop_epoch_for_test, queue_epoch_for_test};
