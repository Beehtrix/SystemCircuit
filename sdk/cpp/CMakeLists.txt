cmake_minimum_required(VERSION 3.16)
project(systemcircuit_sdk VERSION 0.1.0 LANGUAGES CXX)

add_library(systemcircuit_sdk INTERFACE)
add_library(systemcircuit::sdk ALIAS systemcircuit_sdk)

target_include_directories(
    systemcircuit_sdk
    INTERFACE
        $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
        $<INSTALL_INTERFACE:include>
)
target_compile_features(systemcircuit_sdk INTERFACE cxx_std_17)

include(CTest)
if(BUILD_TESTING)
    add_executable(test_systemcircuit_sdk tests/test_sdk.cpp)
    target_link_libraries(test_systemcircuit_sdk PRIVATE systemcircuit_sdk)
    add_test(NAME test_systemcircuit_sdk COMMAND test_systemcircuit_sdk)
endif()
