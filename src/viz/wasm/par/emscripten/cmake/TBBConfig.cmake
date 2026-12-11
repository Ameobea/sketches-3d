# Stands in for oneTBB: the headers in ../tbb implement the subset Manifold uses on `par`.
add_library(TBB::tbb INTERFACE IMPORTED)
target_include_directories(TBB::tbb INTERFACE "${CMAKE_CURRENT_LIST_DIR}/..")
set(TBB_FOUND TRUE)
