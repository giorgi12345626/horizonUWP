#[derive(Debug)]
pub struct DynLib {
    inner: libloading::Library,
}

impl DynLib {
    pub unsafe fn new<P>(filename: P) -> Result<Self, libloading::Error>
    where
        P: AsRef<std::ffi::OsStr>,
    {
        let filename = filename.as_ref();
        match unsafe { libloading::Library::new(filename) } {
            Ok(inner) => Ok(Self { inner }),
            Err(first_err) => {
                #[cfg(target_abi = "uwp")]
                {
                    if let Some(file_name) = std::path::Path::new(filename).file_name() {
                        use std::os::windows::ffi::OsStrExt as _;
                        let wide: alloc::vec::Vec<u16> =
                            file_name.encode_wide().chain(core::iter::once(0)).collect();
                        let display = file_name.to_string_lossy();
                        match unsafe {
                            windows::Win32::System::LibraryLoader::LoadPackagedLibrary(
                                windows::core::PCWSTR(wide.as_ptr()),
                                None,
                            )
                        } {
                            Ok(hmodule) if !hmodule.is_invalid() => {
                                let os_lib = unsafe {
                                    libloading::os::windows::Library::from_raw(hmodule.0 as _)
                                };
                                log::info!(
                                    "wgpu-hal: loaded packaged library '{display}' via LoadPackagedLibrary"
                                );
                                return Ok(Self {
                                    inner: libloading::Library::from(os_lib),
                                });
                            }
                            Ok(_) => {
                                log::warn!(
                                    "wgpu-hal: LoadPackagedLibrary('{display}') returned invalid HMODULE (initial LoadLibrary error: {first_err})"
                                );
                            }
                            Err(pkg_err) => {
                                log::warn!(
                                    "wgpu-hal: LoadPackagedLibrary('{display}') failed: {pkg_err:?} (initial LoadLibrary error: {first_err})"
                                );
                            }
                        }
                    }
                }
                Err(first_err)
            }
        }
    }

    pub unsafe fn get<T>(
        &self,
        symbol: &[u8],
    ) -> Result<libloading::Symbol<'_, T>, crate::DeviceError> {
        unsafe { self.inner.get(symbol) }.map_err(|e| match e {
            libloading::Error::GetProcAddress { .. } | libloading::Error::GetProcAddressUnknown => {
                crate::DeviceError::Unexpected
            }
            libloading::Error::IncompatibleSize
            | libloading::Error::CreateCString { .. }
            | libloading::Error::CreateCStringWithTrailing { .. } => crate::hal_internal_error(e),
            _ => crate::DeviceError::Unexpected, // could be unreachable!() but we prefer to be more robust
        })
    }
}
