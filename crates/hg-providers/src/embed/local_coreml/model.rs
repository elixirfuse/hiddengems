//! The Core ML boundary: every `unsafe` block of the provider is in this file.
//!
//! Objective-C exceptions are not caught, so nothing here may raise one: names, shapes and
//! types are fixed by the pinned model, and [`supported`] gates every newer-than-13 API.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AllocAnyThread, available};
use objc2_core_ml::{
    MLComputeUnits, MLDictionaryFeatureProvider, MLFeatureProvider, MLFeatureValue, MLModel,
    MLModelConfiguration, MLMultiArray, MLMultiArrayDataType,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSProcessInfo, NSString, NSURL};

use hiddengems_core::error::Result;

use super::provider_error;
use super::table::HIDDEN;

/// One package holding several functions needs macOS 15.
pub(super) fn supported() -> bool {
    available!(macos = 15.0)
}

/// The macOS build, because an update can change what the compiler writes.
pub(super) fn os_build() -> String {
    NSProcessInfo::processInfo()
        .operatingSystemVersionString()
        .to_string()
}

fn describe(what: &str, error: &NSError) -> hiddengems_core::error::Error {
    provider_error(format!(
        "{what}: {} ({} {})",
        error.localizedDescription(),
        error.domain(),
        error.code()
    ))
}

/// Compiles an `.mlpackage` and returns where Core ML left the result, in a temporary
/// folder the caller must move it out of.
pub(super) fn compile(package: &Path) -> Result<PathBuf> {
    let url = NSURL::from_file_path(package)
        .ok_or_else(|| provider_error(format!("bad path {}", package.display())))?;
    autoreleasepool(|_| {
        // SAFETY: a valid file URL. The replacement for this call only adds a completion
        // handler; the caller is already on a background thread.
        #[allow(deprecated)]
        let compiled = unsafe { MLModel::compileModelAtURL_error(&url) }
            .map_err(|e| describe("compiling the model", &e))?;
        compiled
            .to_file_path()
            .ok_or_else(|| provider_error("the compiled model has no file path"))
    })
}

struct SendModel(Retained<MLModel>);
// SAFETY: MLModel is not tied to a thread, and the mutex in `Function` keeps it to one
// prediction at a time.
unsafe impl Send for SendModel {}

/// One `embed_<length>` function of the package: a fixed number of tokens in, one vector out.
pub(super) struct Function {
    model: Mutex<SendModel>,
    length: usize,
}

impl Function {
    /// Loads the function for the Neural Engine. The first load on a computer compiles it
    /// for that chip, which takes many seconds; macOS caches the result per app.
    pub(super) fn load(compiled: &Path, length: usize) -> Result<Self> {
        if !supported() {
            return Err(provider_error("Core ML search needs macOS 15"));
        }
        let url = NSURL::from_directory_path(compiled)
            .ok_or_else(|| provider_error(format!("bad path {}", compiled.display())))?;
        autoreleasepool(|_| {
            // SAFETY: a fresh configuration, and `setFunctionName` is behind `supported`.
            let model = unsafe {
                let configuration = MLModelConfiguration::new();
                configuration.setComputeUnits(MLComputeUnits::CPUAndNeuralEngine);
                let name = NSString::from_str(&format!("embed_{length}"));
                configuration.setFunctionName(Some(&name));
                MLModel::modelWithContentsOfURL_configuration_error(&url, &configuration)
            }
            .map_err(|e| describe(&format!("loading embed_{length}"), &e))?;
            Ok(Self {
                model: Mutex::new(SendModel(model)),
                length,
            })
        })
    }

    /// `embeddings` is `length` rows of [`HIDDEN`] f16 values; `mask` is one f16 per row.
    pub(super) fn run(&self, embeddings: &[u16], mask: &[u16]) -> Result<Vec<f32>> {
        autoreleasepool(|_| {
            let values = [
                feature(&[1, self.length, HIDDEN], embeddings)?,
                feature(&[1, self.length], mask)?,
            ];
            let keys = [
                NSString::from_str("inputs_embeds"),
                NSString::from_str("attention_mask"),
            ];
            let dictionary = NSDictionary::<NSString, AnyObject>::from_slices(
                &[&*keys[0], &*keys[1]],
                &[values[0].as_ref(), values[1].as_ref()],
            );
            // SAFETY: every value is an MLFeatureValue, as the initializer requires.
            let input = unsafe {
                MLDictionaryFeatureProvider::initWithDictionary_error(
                    MLDictionaryFeatureProvider::alloc(),
                    &dictionary,
                )
            }
            .map_err(|e| describe("model input", &e))?;
            let model = self
                .model
                .lock()
                .map_err(|_| provider_error("model mutex poisoned"))?;
            // SAFETY: the input names, shapes and types match this function's description.
            let output = unsafe {
                model
                    .0
                    .predictionFromFeatures_error(ProtocolObject::from_ref(&*input))
            }
            .map_err(|e| describe("running the model", &e))?;
            // SAFETY: reads on the live output provider.
            let array = unsafe {
                output
                    .featureValueForName(&NSString::from_str("embedding"))
                    .and_then(|value| value.multiArrayValue())
            }
            .ok_or_else(|| provider_error("the model returned no `embedding`"))?;
            read(&array)
        })
    }
}

fn numbers(values: &NSArray<NSNumber>) -> Vec<isize> {
    values.iter().map(|value| value.integerValue()).collect()
}

fn feature(shape: &[usize], values: &[u16]) -> Result<Retained<MLFeatureValue>> {
    if values.len() != shape.iter().product::<usize>() {
        return Err(provider_error(format!(
            "{} values do not fill {shape:?}",
            values.len()
        )));
    }
    let sizes: Vec<_> = shape
        .iter()
        .map(|size| NSNumber::numberWithInteger(*size as isize))
        .collect();
    // SAFETY: a valid shape; the array starts uninitialized and is filled below.
    let array = unsafe {
        MLMultiArray::initWithShape_dataType_error(
            MLMultiArray::alloc(),
            &NSArray::from_retained_slice(&sizes),
            MLMultiArrayDataType::Float16,
        )
    }
    .map_err(|e| describe("model input", &e))?;

    let mut dense = vec![1isize; shape.len()];
    for axis in (1..shape.len()).rev() {
        dense[axis - 1] = dense[axis] * shape[axis] as isize;
    }
    let written = RefCell::new(false);
    let write = RcBlock::new(
        |bytes: NonNull<c_void>, size: isize, strides: NonNull<NSArray<NSNumber>>| {
            // SAFETY: Core ML keeps the strides alive for the length of the block.
            let strides = numbers(unsafe { strides.as_ref() });
            if strides == dense
                && usize::try_from(size).is_ok_and(|bytes_len| bytes_len >= size_of_val(values))
            {
                // SAFETY: the buffer is writable for `size` bytes inside the block, aligned
                // for its element type, and separate from `values`.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        values.as_ptr(),
                        bytes.as_ptr().cast::<u16>(),
                        values.len(),
                    );
                }
                *written.borrow_mut() = true;
            }
        },
    );
    // SAFETY: runs the block before returning.
    unsafe { array.getMutableBytesWithHandler(&write) };
    if !*written.borrow() {
        return Err(provider_error("unexpected Core ML input layout"));
    }
    // SAFETY: wraps a live array.
    Ok(unsafe { MLFeatureValue::featureValueWithMultiArray(&array) })
}

/// Reads the one-row f32 output.
fn read(array: &MLMultiArray) -> Result<Vec<f32>> {
    // SAFETY: property reads on a live array.
    let (kind, shape, strides) = unsafe {
        (
            array.dataType(),
            numbers(&array.shape()),
            numbers(&array.strides()),
        )
    };
    let [1, width] = shape[..] else {
        return Err(provider_error(format!("unexpected output shape {shape:?}")));
    };
    if kind != MLMultiArrayDataType::Float32 || strides.last() != Some(&1) || width < 0 {
        return Err(provider_error(format!(
            "unexpected Core ML output: type {}, shape {shape:?}, strides {strides:?}",
            kind.0
        )));
    }
    let width = width as usize;
    let vector = RefCell::new(Vec::new());
    let copy = RcBlock::new(|bytes: NonNull<c_void>, size: isize| {
        let needed = width.saturating_mul(size_of::<f32>());
        if usize::try_from(size).is_ok_and(|bytes_len| bytes_len >= needed) {
            // SAFETY: the buffer is readable for `needed` bytes inside the block, and its one
            // row is contiguous (checked above). Copying byte-wise avoids alignment assumptions.
            let raw = unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), needed) };
            *vector.borrow_mut() = raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&chunk| f32::from_ne_bytes(chunk))
                .collect();
        }
    });
    // SAFETY: runs the block before returning.
    unsafe { array.getBytesWithHandler(&copy) };
    drop(copy);
    Ok(vector.into_inner())
}
