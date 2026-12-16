# translay_bergamot.dll: C API over Bergamot. Included by inject.cmake (deferred) into the upstream
# inference directory, so compile flags (/MT, /arch:AVX2, /GL) and definitions match upstream.
add_library(translay_bergamot SHARED
  "${TRANSLAY_BERGAMOT_DIR}/translay_bergamot.cpp"
  "${TRANSLAY_BERGAMOT_DIR}/translay_bergamot.h")
target_compile_definitions(translay_bergamot PRIVATE TB_BUILDING_DLL)
target_link_libraries(translay_bergamot PRIVATE bergamot-translator-source)
# Upstream objects are built with /GL. Keep a PDB for crash analysis; it is not shipped.
target_link_options(translay_bergamot PRIVATE /LTCG /OPT:REF /OPT:ICF /DEBUG)
