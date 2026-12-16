# Passed to the upstream bergamot project by tools/build-bergamot.ps1 via
# CMAKE_PROJECT_bergamot_translator_INCLUDE. It runs at the end of the upstream project() call;
# the include below is deferred until the upstream inference directory is fully processed, so the
# target it defines lives in that directory scope with the same flags and definitions as the
# upstream translator-cli. (CMake forbids add_subdirectory in deferred calls, hence include.)
set(TRANSLAY_BERGAMOT_DIR "${CMAKE_CURRENT_LIST_DIR}")
cmake_language(DEFER CALL include "${TRANSLAY_BERGAMOT_DIR}/translay_bergamot.cmake")
