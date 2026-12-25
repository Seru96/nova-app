# Xcode compila sin las variables de entorno, y CMake usaría la última versión
# de iOS en vez de la mínima de Nova, que está en tauri.conf.json.
if(CMAKE_SYSTEM_NAME STREQUAL "iOS")
  set(CMAKE_OSX_DEPLOYMENT_TARGET "15.0" CACHE STRING "" FORCE)
endif()
