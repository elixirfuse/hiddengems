# llama.cpp and whisper.cpp each carry their own version of ggml, with the same function
# names. Linked into one app, whisper.cpp silently runs on llama.cpp's copy: some structs
# differ, and transcription took three times as long (0.9.5 on 0.26.0, M4 Max). This gives
# every ggml name inside whisper.cpp a prefix, so both copies fit in one binary.
#
# .cargo/config.toml hands this file to every CMake build; only whisper.cpp needs it. The
# names are read from its sources, so an update of whisper-rs needs no change here.
if(NOT PROJECT_NAME STREQUAL "whisper.cpp")
  return()
endif()

file(GLOB_RECURSE sources
  "${PROJECT_SOURCE_DIR}/ggml/include/*.h"
  "${PROJECT_SOURCE_DIR}/ggml/src/*.h"
  "${PROJECT_SOURCE_DIR}/ggml/src/*.c"
  "${PROJECT_SOURCE_DIR}/ggml/src/*.cpp")
set(names ggml) # The C++ namespace.
foreach(source IN LISTS sources)
  file(READ "${source}" text)
  string(REGEX MATCHALL "(ggml|gguf|quantize|dequantize|iq2xs|iq3xs)_[A-Za-z0-9_]+" found "${text}")
  list(APPEND names ${found})
endforeach()
list(REMOVE_DUPLICATES names)
if(NOT "ggml_init" IN_LIST names)
  message(FATAL_ERROR "No ggml names found in ${PROJECT_SOURCE_DIR}/ggml")
endif()

set(header "${PROJECT_BINARY_DIR}/own-ggml.h")
set(defines "")
foreach(name IN LISTS names)
  string(APPEND defines "#define ${name} whisper_own_${name}\n")
endforeach()
file(WRITE "${header}" "${defines}")
if(MSVC)
  add_compile_options("$<$<COMPILE_LANGUAGE:C,CXX>:/FI${header}>")
else()
  add_compile_options("$<$<COMPILE_LANGUAGE:C,CXX>:SHELL:-include \"${header}\">")
endif()
