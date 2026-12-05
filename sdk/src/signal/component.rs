use crate::component::decimal;
use crate::signal::wire_v010::{self, Descriptor, MAX_SETTINGS_BYTES};
use crate::signal::{DescribeSignal, Poll, SignalSource};

mod manifest;

pub use manifest::ManifestBytes;

#[expect(clippy::same_length_and_capacity, reason = "wit-bindgen generates this lift")]
pub mod bindings {
    wit_bindgen::generate!({
        world: "signal",
        path: "wit/signal.wit",
        pub_export_macro: true,
        export_macro_name: "__export_signal_world",
        default_bindings_module: "::bb_strategy_sdk::signal::component::bindings",
        runtime_path: "::bb_strategy_sdk::__rt",
    });
}

pub use bindings::exports::bb::signal::adapter as w;

pub fn describe<S: DescribeSignal>() -> String {
    Descriptor::of::<S>().encode().unwrap_or_default()
}

pub fn init<S: SignalSource>(settings: &str) -> Result<S, String> {
    if settings.len() > MAX_SETTINGS_BYTES {
        return Err("signal settings exceed their byte limit".into());
    }
    S::from_settings(settings).map_err(|error| error.0)
}

pub fn poll(
    source: &mut impl SignalSource,
    now_ms: u64,
    answers: &str,
) -> Result<w::PollResult, String> {
    let answers = wire_v010::decode_answers(answers)?;
    Ok(match source.poll(now_ms, &answers)? {
        Poll::Need(needs) => w::PollResult::Needs(wire_v010::encode_needs(needs)?),
        Poll::Reading(reading) => {
            let decimal::WireDecimal { hi, lo, scale } = decimal::encode(reading.value);
            w::PollResult::Reading(w::Reading {
                value: w::Decimal { hi, lo, scale },
                event_at_ms: reading.event_at_ms,
            })
        }
        Poll::Nothing => w::PollResult::Nothing,
    })
}

/// Exports a signal source as `bb:signal/adapter` and embeds the capabilities the owner reviews.
#[macro_export]
macro_rules! export_signal {
    ($source:ty, hosts: $hosts:expr, secrets: $secrets:expr, interval: $interval:expr $(,)?) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            use $crate::signal::component::{self, ManifestBytes, w};

            const MANIFEST: ManifestBytes = ManifestBytes::new(
                <$source as $crate::signal::DescribeSignal>::NAME,
                <$source as $crate::signal::DescribeSignal>::VERSION,
                $hosts,
                $secrets,
                $interval,
            );

            #[used]
            #[allow(unsafe_code, reason = "a custom WASM section contains the inert manifest")]
            #[unsafe(link_section = "bb-signal-meta")]
            static SIGNAL_MANIFEST: [u8; MANIFEST.byte_len()] = MANIFEST.bytes();

            ::std::thread_local! {
                static SOURCE: ::std::cell::RefCell<Option<$source>> = const {
                    ::std::cell::RefCell::new(None)
                };
            }

            struct SignalComponent;

            impl w::Guest for SignalComponent {
                fn describe() -> ::std::string::String {
                    component::describe::<$source>()
                }

                fn init(settings: ::std::string::String) -> Result<(), ::std::string::String> {
                    let source = component::init::<$source>(&settings)?;
                    SOURCE.with(|slot| *slot.borrow_mut() = Some(source));
                    Ok(())
                }

                fn poll(
                    now_ms: u64,
                    answers: ::std::string::String,
                ) -> Result<w::PollResult, ::std::string::String> {
                    SOURCE.with(|slot| {
                        let mut slot = slot.borrow_mut();
                        let source =
                            slot.as_mut().ok_or("the signal source was not initialized")?;
                        component::poll(source, now_ms, &answers)
                    })
                }
            }

    component::bindings::__export_signal_world!(SignalComponent
                        with_types_in $crate::signal::component::bindings);
        };
    };
}
