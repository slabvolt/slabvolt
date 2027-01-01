# Slabvolt test firmware: esp32c3-idf-adc-pwm (AGPL-3.0-or-later).
cmake_minimum_required(VERSION 3.16)
include($ENV{IDF_PATH}/tools/cmake/project.cmake)
project(esp32c3-idf-adc-pwm)
if(DEFINED ENV{IDF_TOOLS_PATH})
    get_filename_component(_idf_tools_real "$ENV{IDF_TOOLS_PATH}" REALPATH)
    idf_build_set_property(COMPILE_OPTIONS "-fdebug-prefix-map=${_idf_tools_real}=/IDF_TOOLS" APPEND)
    idf_build_set_property(COMPILE_OPTIONS "-ffile-prefix-map=${_idf_tools_real}=/IDF_TOOLS" APPEND)
endif()
