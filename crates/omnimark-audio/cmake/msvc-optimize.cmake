# The `cmake` crate replaces MSVC's per-configuration flags and drops the optimisation level, which
# makes whisper.cpp more than ten times slower. Put it back. Included after every project() call.
if(MSVC)
  foreach(config RELEASE RELWITHDEBINFO)
    foreach(language C CXX)
      string(APPEND CMAKE_${language}_FLAGS_${config} " /O2 /Ob2 /DNDEBUG")
    endforeach()
  endforeach()
endif()
