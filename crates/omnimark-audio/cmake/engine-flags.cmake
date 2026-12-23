# Compiler flags for whisper.cpp. Included after every project() call. Cargo does not notice changes
# here or in .cargo/config.toml: run `cargo clean -p whisper-rs-sys` after one.

# The `cmake` crate replaces MSVC's per-configuration flags and drops the optimisation level, which
# makes whisper.cpp more than ten times slower. Put it back.
if(MSVC)
  foreach(config RELEASE RELWITHDEBINFO)
    foreach(language C CXX)
      string(APPEND CMAKE_${language}_FLAGS_${config} " /O2 /Ob2 /DNDEBUG")
    endforeach()
  endforeach()
endif()

# ggml asks for the BLAS interface that Accelerate has only since macOS 13.3; on older systems the
# first matrix multiplication would crash. Use the classic one, which every version has.
if(APPLE)
  add_compile_options(-UACCELERATE_NEW_LAPACK -UACCELERATE_LAPACK_ILP64)
endif()
