# CMake can leave the Windows architecture empty with Ninja + MSVC.
# This package targets x64. Without the architecture ggml builds scalar kernels.
if(WIN32 AND MSVC AND NOT CMAKE_SYSTEM_PROCESSOR AND CMAKE_SIZEOF_VOID_P EQUAL 8)
    set(CMAKE_SYSTEM_PROCESSOR "AMD64")
endif()
