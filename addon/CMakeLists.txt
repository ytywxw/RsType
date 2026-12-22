cmake_minimum_required(VERSION 3.16)
project(rstype-addon CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(NOT CMAKE_BUILD_TYPE)
    set(CMAKE_BUILD_TYPE Release)
endif()

find_package(PkgConfig REQUIRED)
pkg_check_modules(FCITX5 REQUIRED IMPORTED_TARGET Fcitx5Core Fcitx5Utils)
pkg_check_modules(GIO REQUIRED IMPORTED_TARGET glib-2.0 gobject-2.0 gio-2.0)

# Rust 引擎静态库（由 cargo build --release -p rstype-ffi 生成）
set(RSTYPE_CORE_LIB "" CACHE FILEPATH "lib rstype_ffi.a 的绝对路径")
if(RSTYPE_CORE_LIB)
    set(CORE_LIB "${RSTYPE_CORE_LIB}")
else()
    set(CORE_LIB "${CMAKE_CURRENT_SOURCE_DIR}/../target/release/librstype_ffi.a")
endif()
if(NOT EXISTS "${CORE_LIB}")
    message(FATAL_ERROR "找不到 Rust 静态库: ${CORE_LIB}。请先 cargo build --release -p rstype-ffi，或用 -DRSTYPE_CORE_LIB=... 指定")
endif()

add_library(rstype MODULE rstype.cpp)
target_link_libraries(rstype PRIVATE PkgConfig::FCITX5 PkgConfig::GIO "${CORE_LIB}" dl pthread X11)
target_compile_options(rstype PRIVATE -Wall -Wextra)
set_target_properties(rstype PROPERTIES PREFIX "lib" OUTPUT_NAME "rstype")

# 安装布局：与 fcitx5 的 addon 目录一致（由 CMAKE_INSTALL_PREFIX 决定，默认 /usr）
include(GNUInstallDirs)
set(RSTYPE_FCITX5_ADDON_DIR "${CMAKE_INSTALL_LIBDIR}/fcitx5" CACHE PATH "fcitx5 addon 库目录")

install(TARGETS rstype LIBRARY DESTINATION "${RSTYPE_FCITX5_ADDON_DIR}")

# 注册文件与图标、主题（若在仓库根执行安装，SOURCE 目录指向仓库根）
get_filename_component(RSTYPE_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/.." ABSOLUTE)
install(FILES "${RSTYPE_ROOT}/addon/data/rstype-addon.conf"
        DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/addon"
        RENAME "rstype.conf")
install(FILES "${RSTYPE_ROOT}/addon/data/rstype-inputmethod.conf"
        DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/inputmethod"
        RENAME "rstype.conf")
install(DIRECTORY "${RSTYPE_ROOT}/themes/rstype" "${RSTYPE_ROOT}/themes/rstype-dark"
        "${RSTYPE_ROOT}/themes/rstype-1x" "${RSTYPE_ROOT}/themes/rstype-dark-1x"
        DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/themes")
install(FILES "${RSTYPE_ROOT}/addon/data/rstype.svg"
        DESTINATION "${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps")
# 托盘图标：多尺寸透明 PNG 为主（预栅格化，避免部分面板的 SVG 渲染器忽略 mask 显示成实心方块）
foreach(tray_size 16 22 24 32 48 64 128 256)
    install(FILES "${RSTYPE_ROOT}/addon/data/tray-icons/${tray_size}x${tray_size}/rstype-tray-light.png"
            "${RSTYPE_ROOT}/addon/data/tray-icons/${tray_size}x${tray_size}/rstype-tray-dark.png"
            DESTINATION "${CMAKE_INSTALL_DATADIR}/icons/hicolor/${tray_size}x${tray_size}/apps")
endforeach()
# 兼容回退：无 mask 的 evenodd 镂空 SVG（旧面板缓存 scalable/apps 路径或缺少 PNG 时也能正确显示）
install(FILES "${RSTYPE_ROOT}/addon/data/tray-src/rstype-tray-light.svg"
              "${RSTYPE_ROOT}/addon/data/tray-src/rstype-tray-dark.svg"
        DESTINATION "${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps")
install(FILES "${RSTYPE_ROOT}/themes/palette.json"
        DESTINATION "${CMAKE_INSTALL_DATADIR}/rstype")
