//! Windows low-delay H.264. The encoder owns its own MTA and never touches the UI device.
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
            Variant::VARIANT,
        },
    },
    core::{Error, GUID, Interface, Result},
};

pub struct Media;
impl Media {
    pub fn start() -> Option<Self> {
        // Only constructed and dropped on the video worker.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
                CoUninitialize();
                return None;
            }
        }
        Some(Self)
    }
}
impl Drop for Media {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize()
        }
    }
}

pub struct Hardware {
    activate: IMFActivate,
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    area: usize,
    frame: i64,
    needs: bool,
    headers: Vec<u8>,
}
fn kind(sub: GUID, [w, h]: [u32; 2]) -> Result<IMFMediaType> {
    unsafe {
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &sub)?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, (60u64 << 32) | 1)?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as _)?;
        mt.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as _)?;
        mt.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as _)?;
        Ok(mt)
    }
}
impl Hardware {
    pub fn new(size: [u32; 2], bps: u32) -> Option<Self> {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        // Own each activation exactly once and release the COM-allocated array.
        let mut choices = Vec::new();
        unsafe {
            let (mut list, mut count) = (std::ptr::null_mut(), 0);
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input),
                Some(&output),
                &mut list,
                &mut count,
            )
            .ok()?;
            for i in 0..count as usize {
                choices.extend(list.add(i).read());
            }
            CoTaskMemFree(Some(list.cast()));
        }
        for item in choices {
            if let Ok(enc) = Self::open(&item, size, bps) {
                return Some(enc);
            }
            unsafe {
                let _ = item.ShutdownObject();
            }
        }
        None
    }
    fn open(item: &IMFActivate, size: [u32; 2], bps: u32) -> Result<Self> {
        unsafe {
            let transform: IMFTransform = item.ActivateObject()?;
            let props = transform.GetAttributes()?;
            props.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = props.SetUINT32(&MF_LOW_LATENCY, 1);
            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let set = |k: &GUID, v: VARIANT| {
                    let _ = api.SetValue(k, &v);
                };
                set(&CODECAPI_AVLowLatencyMode, true.into());
                set(
                    &CODECAPI_AVEncCommonRateControlMode,
                    (eAVEncCommonRateControlMode_CBR.0 as u32).into(),
                );
                set(&CODECAPI_AVEncCommonMeanBitRate, bps.into());
                set(&CODECAPI_AVEncMPVGOPSize, 60u32.into());
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
            }
            let out = kind(MFVideoFormat_H264, size)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bps)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as _)?;
            transform.SetOutputType(0, &out, 0)?;
            transform.SetInputType(0, &kind(MFVideoFormat_NV12, size)?, 0)?;
            let events = transform.cast()?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                activate: item.clone(),
                transform,
                events,
                area: (size[0] * size[1]) as usize,
                frame: 0,
                needs: false,
                headers: vec![],
            })
        }
    }
    pub fn encode(&mut self, data: &[u8], key: bool) -> Result<Vec<u8>> {
        let limit = Instant::now() + Duration::from_millis(if self.frame == 0 { 180 } else { 65 });
        let mut sent = false;
        while Instant::now() < limit {
            // The input buffer belongs to the sample. No borrowed mapped memory
            // escapes this call even if the driver retains a reference.
            unsafe {
                if self.needs && !sent {
                    let n = self.area;
                    if data.len() != n * 3 / 2 {
                        return Err(Error::from_hresult(MF_E_INVALIDMEDIATYPE));
                    }
                    let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
                    let mut raw = std::ptr::null_mut();
                    buffer.Lock(&mut raw, None, None)?;
                    let bytes = std::slice::from_raw_parts_mut(raw, data.len());
                    bytes[..n].copy_from_slice(&data[..n]);
                    let (u, v) = data[n..].split_at(n / 4);
                    for ((pair, a), b) in bytes[n..].chunks_exact_mut(2).zip(u).zip(v) {
                        pair[0] = *a;
                        pair[1] = *b;
                    }
                    buffer.Unlock()?;
                    buffer.SetCurrentLength(data.len() as u32)?;
                    let sample = MFCreateSample()?;
                    sample.AddBuffer(&buffer)?;
                    sample.SetSampleTime(self.frame * 10_000_000 / 60)?;
                    sample.SetSampleDuration(10_000_000 / 60)?;
                    if key && let Ok(api) = self.transform.cast::<ICodecAPI>() {
                        let _ =
                            api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
                    }
                    self.transform.ProcessInput(0, &sample, 0)?;
                    self.frame += 1;
                    self.needs = false;
                    sent = true;
                }
                let event = match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        std::thread::sleep(Duration::from_micros(450));
                        continue;
                    }
                    value => value?,
                };
                event.GetStatus()?.ok()?;
                let tag = MF_EVENT_TYPE(event.GetType()? as i32);
                if tag == METransformNeedInput {
                    self.needs = true;
                }
                if tag != METransformHaveOutput {
                    continue;
                }
                let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
                let result = self.transform.ProcessOutput(0, &mut out, &mut 0);
                let sample = std::mem::ManuallyDrop::take(&mut out[0].pSample);
                drop(std::mem::ManuallyDrop::take(&mut out[0].pEvents));
                if result
                    .as_ref()
                    .is_err_and(|e| e.code() == MF_E_TRANSFORM_STREAM_CHANGE)
                {
                    let ty = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &ty, 0)?;
                    continue;
                }
                result?;
                let Some(sample) = sample else { continue };
                let buf = sample.ConvertToContiguousBuffer()?;
                let (mut raw, mut len) = (std::ptr::null_mut(), 0);
                buf.Lock(&mut raw, None, Some(&mut len))?;
                let mut bytes = if len > 0 {
                    std::slice::from_raw_parts(raw, len as usize).to_vec()
                } else {
                    vec![]
                };
                buf.Unlock()?;
                let mut sets = Vec::new();
                let mut intra = false;
                let mut offset = None;
                for (i, unit) in bytes.windows(4).enumerate() {
                    if unit[..3] != [0, 0, 1] {
                        continue;
                    }
                    if let Some(start) = offset.take() {
                        sets.extend_from_slice(&bytes[start..i])
                    }
                    match unit[3] & 31 {
                        7 | 8 => offset = Some(i),
                        5 => intra = true,
                        _ => {}
                    }
                }
                if !sets.is_empty() {
                    self.headers = sets
                } else if intra {
                    bytes.splice(0..0, self.headers.iter().copied());
                }
                if self.headers.is_empty() || (self.frame == 1 && !intra) {
                    return Err(Error::from_hresult(MF_E_INVALIDMEDIATYPE));
                }
                return Ok(bytes);
            }
        }
        Err(Error::from_hresult(MF_E_NOTACCEPTING))
    }
}
impl Drop for Hardware {
    fn drop(&mut self) {
        unsafe {
            if let Ok(obj) = self.transform.cast::<IMFShutdown>() {
                let _ = obj.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}
