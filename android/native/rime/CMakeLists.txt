cmake_minimum_required(VERSION 3.22)
project(relay_rime LANGUAGES C CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_POLICY_DEFAULT_CMP0077 NEW)
set(CMAKE_POLICY_VERSION_MINIMUM 3.10)
add_compile_options("-ffile-prefix-map=${CMAKE_SOURCE_DIR}=." "-ffile-prefix-map=${CMAKE_BINARY_DIR}=build")

foreach(x BUILD_SHARED_LIBS BUILD_TESTING
          YAML_CPP_BUILD_TOOLS YAML_CPP_BUILD_TESTS YAML_CPP_INSTALL
          SNAPPY_BUILD_TESTS SNAPPY_BUILD_BENCHMARKS SNAPPY_INSTALL
          LEVELDB_BUILD_TESTS LEVELDB_BUILD_BENCHMARKS LEVELDB_INSTALL
          ENABLE_TOOLS OPENCC_ENABLE_INSTALL BUILD_OPENCC_JIEBA_PLUGIN)
  set(${x} OFF CACHE BOOL "" FORCE)
endforeach()
set(HAVE_SNAPPY ON CACHE BOOL "")
set(USE_SYSTEM_MARISA ON CACHE BOOL "")
set(LIBMARISA marisa CACHE STRING "")
set(deps librime/deps)
add_subdirectory(${deps}/yaml-cpp EXCLUDE_FROM_ALL)
add_subdirectory(snappy EXCLUDE_FROM_ALL)
add_subdirectory(${deps}/leveldb EXCLUDE_FROM_ALL)
add_subdirectory(${deps}/marisa-trie EXCLUDE_FROM_ALL)
add_subdirectory(${deps}/opencc EXCLUDE_FROM_ALL)
file(GLOB headers "${deps}/opencc/src/*.hpp")
file(COPY ${headers} DESTINATION "${CMAKE_BINARY_DIR}/include/opencc")
set(RIME_DATA_DIR "rime-data")
configure_file(librime/src/rime/build_config.h.in "${CMAKE_BINARY_DIR}/include/rime/build_config.h")
file(GLOB core librime/src/*.cc librime/src/rime/*.cc librime/src/rime/*/*.cc)
# Link the four upstream Octagram sources directly, excluding its desktop
# command-line tools. Rime's default module list consumes a Boost PP sequence.
file(GLOB octagram librime-octagram/src/*.cc)
add_library(rime SHARED ${core} ${octagram})
target_compile_definitions(rime PRIVATE BOOST_DLL_USE_STD_FS RIME_BUILD_SHARED_LIBS=1 RIME_VERSION="1.17.0" "RIME_EXTRA_MODULES=(octagram)" YAML_CPP_STATIC_DEFINE Opencc_BUILT_AS_STATIC)
target_include_directories(rime PRIVATE librime/include librime/src "${CMAKE_BINARY_DIR}/include" "${BOOST_HEADERS}")
target_compile_options(rime PRIVATE -Wno-deprecated-declarations)
target_link_libraries(rime PRIVATE leveldb marisa yaml-cpp libopencc dl log)
target_link_options(rime PRIVATE "-Wl,--version-script=${CMAKE_SOURCE_DIR}/exports.map" -Wl,-z,max-page-size=16384 -Wl,--no-undefined -Wl,--gc-sections -Wl,-s)
target_precompile_headers(rime PRIVATE <rime/common.h>)
