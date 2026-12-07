# WeScene: the compiled QML module the Plasma wallpaper plugin uses to show
# frames from wallpaper-fetcher-renderer (see renderer/crates/werender/src/protocol.rs).
#
# Built against the oldest Qt 6 we support, with public API only, so one
# build loads into newer Qt versions. The build directory's WeScene/ folder
# (qmldir, libwescene.so, wescene.qmltypes) is copied into the wallpaper
# package as contents/ui/WeScene/ and imported there as `import "WeScene"`.
cmake_minimum_required(VERSION 3.21)
project(wescene LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.5 REQUIRED COMPONENTS Gui Quick)
find_package(PkgConfig REQUIRED)
pkg_check_modules(EGL REQUIRED IMPORTED_TARGET egl)

qt_standard_project_setup(REQUIRES 6.5)

qt_add_qml_module(wescene
    URI WeScene
    VERSION 1.0
    PLUGIN_TARGET wescene
    OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/WeScene
    SOURCES sceneview.h sceneview.cpp
)
target_link_libraries(wescene PRIVATE Qt6::Gui Qt6::Quick PkgConfig::EGL)
