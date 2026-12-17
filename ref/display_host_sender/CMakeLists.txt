cmake_minimum_required(VERSION 3.22)

set(_idf_version_cmake "$ENV{IDF_PATH}/tools/cmake/version.cmake")
if(NOT EXISTS "${_idf_version_cmake}")
    message(FATAL_ERROR "IDF_PATH 未指向 ESP-IDF。本工程需要 ESP-IDF 6.1.0 或更新版本。")
endif()
include("${_idf_version_cmake}")
if(IDF_VERSION_MAJOR LESS 6 OR (IDF_VERSION_MAJOR EQUAL 6 AND IDF_VERSION_MINOR LESS 1))
    message(FATAL_ERROR
        "本工程需要 ESP-IDF 6.1.0 或更新版本，当前是 "
        "${IDF_VERSION_MAJOR}.${IDF_VERSION_MINOR}.${IDF_VERSION_PATCH}。")
endif()

include($ENV{IDF_PATH}/tools/cmake/project.cmake)
project(display_host_sender)
