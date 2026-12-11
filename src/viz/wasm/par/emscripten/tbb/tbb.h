// The subset of oneTBB that Manifold uses, on the `par` runtime (../par.h). Chunking depends only
// on the range, never on the thread count. A thread waiting on its own loop doesn't run others'
// (see ISOLATED_WAITS in the crate), so `isolate` is a no-op.
#pragma once
#include <algorithm>
#include <atomic>
#include <cstddef>
#include <exception>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <unordered_map>
#include <utility>
#include <vector>

#include "../par.h"

namespace tbb {

struct split {};
struct auto_partitioner {};
struct affinity_partitioner {};
struct pre_scan_tag {
  static bool is_final_scan() { return false; }
};
struct final_scan_tag {
  static bool is_final_scan() { return true; }
};

template <typename T>
class blocked_range {
  T begin_, end_;
  size_t grain_;

 public:
  blocked_range(T begin, T end, size_t grain = 1) : begin_(begin), end_(end), grain_(grain) {}
  T begin() const { return begin_; }
  T end() const { return end_; }
  size_t size() const { return begin_ < end_ ? static_cast<size_t>(end_ - begin_) : 0; }
  size_t grainsize() const { return grain_; }
  bool empty() const { return size() == 0; }
};

namespace detail {

constexpr size_t kMaxChunks = 64;
constexpr size_t kMaxThreads = 256;

// f(lo, hi) over [0, n); the first exception thrown is rethrown here.
template <typename F>
void run(size_t n, size_t grain, F&& f) {
  struct Ctx {
    F& f;
    std::atomic<bool> failed{false};
    std::exception_ptr err;
  } ctx{f};
  geoscript_par_for(
      n, grain,
      [](void* p, size_t lo, size_t hi) {
        auto& c = *static_cast<Ctx*>(p);
        if (c.failed.load()) return;
        try {
          c.f(lo, hi);
        } catch (...) {
          if (!c.failed.exchange(true)) c.err = std::current_exception();
        }
      },
      &ctx);
  if (ctx.failed) std::rethrow_exception(ctx.err);
}

// Rough: Manifold's loop bodies are tens of ns per item unless it asked for a grain.
struct Sized {
  float prev;
  Sized(size_t n, size_t grain)
      : prev(geoscript_par_sized(n * 0.03f * std::min<size_t>(std::max<size_t>(grain, 1), 64))) {}
  ~Sized() { geoscript_par_sized(prev); }
};

template <typename R>
struct Chunks {
  const R& r;
  size_t n, len, count;
  explicit Chunks(const R& r)
      : r(r),
        n(r.size()),
        len(std::max({r.grainsize(), (n + kMaxChunks - 1) / kMaxChunks, size_t(1)})),
        count((n + len - 1) / len) {}
  R sub(size_t lo, size_t hi) const {
    return R(r.begin() + static_cast<std::ptrdiff_t>(lo), r.begin() + static_cast<std::ptrdiff_t>(hi),
             r.grainsize());
  }
  R operator[](size_t c) const { return sub(c * len, std::min(n, (c + 1) * len)); }
  template <typename F>
  void each(size_t from, size_t to, F&& f) const {
    Sized sized(n, r.grainsize());
    run(to - from, 1, [&](size_t lo, size_t hi) {
      for (size_t c = from + lo; c < from + hi; c++) f(c);
    });
  }
};

inline unsigned thread_index() {
  static std::atomic<unsigned> next{0};
  thread_local unsigned index = next.fetch_add(1);
  if (index >= kMaxThreads) std::terminate();
  return index;
}

}  // namespace detail

template <typename R, typename F>
void parallel_for(const R& r, const F& f) {
  detail::Chunks<R> chunks(r);
  if (chunks.n == 0) return;
  detail::Sized sized(chunks.n, r.grainsize());
  detail::run(chunks.n, chunks.len, [&](size_t lo, size_t hi) { f(chunks.sub(lo, hi)); });
}

template <typename R, typename F, typename P>
void parallel_for(const R& r, const F& f, P&&) {
  parallel_for(r, f);
}

template <typename R, typename V, typename F, typename J>
V parallel_reduce(const R& r, const V& identity, const F& f, const J& join) {
  detail::Chunks<R> chunks(r);
  if (chunks.n == 0) return identity;
  struct Part {
    V v;
  };
  std::vector<Part> parts(chunks.count, Part{identity});
  chunks.each(0, chunks.count, [&](size_t c) { parts[c].v = f(chunks[c], identity); });
  V acc = parts[0].v;
  for (size_t c = 1; c < chunks.count; c++) acc = join(acc, parts[c].v);
  return acc;
}

// One body per chunk, joined pairwise up a tree so a merging join stays O(n log chunks).
template <typename R, typename B>
void parallel_reduce(const R& r, B& body) {
  detail::Chunks<R> chunks(r);
  if (chunks.n == 0) return;
  std::vector<std::unique_ptr<B>> rest;
  for (size_t c = 1; c < chunks.count; c++) rest.push_back(std::make_unique<B>(body, split()));
  auto at = [&](size_t c) -> B& { return c ? *rest[c - 1] : body; };
  chunks.each(0, chunks.count, [&](size_t c) { at(c)(chunks[c]); });
  for (size_t step = 1; step < chunks.count; step *= 2) {
    const size_t pairs = (chunks.count + step - 1) / (2 * step);
    detail::run(pairs, 1, [&](size_t lo, size_t hi) {
      for (size_t p = lo; p < hi; p++) at(2 * step * p).join(at(2 * step * p + step));
    });
  }
}

// Two passes: chunk sums (the first chunk can write its output straight away), then every later
// chunk again from its prefix.
template <typename R, typename V, typename S, typename J>
V parallel_scan(const R& r, const V& identity, const S& scan, const J& join) {
  detail::Chunks<R> chunks(r);
  if (chunks.n == 0) return identity;
  struct Part {
    V v;
  };
  const size_t k = chunks.count;
  std::vector<Part> sums(k, Part{identity});
  chunks.each(0, k - 1, [&](size_t c) { sums[c].v = scan(chunks[c], identity, c == 0); });
  if (k == 1) return scan(chunks[0], identity, true);
  std::vector<Part> before(k, Part{sums[0].v});
  for (size_t c = 2; c < k; c++) before[c].v = join(before[c - 1].v, sums[c - 1].v);
  chunks.each(1, k, [&](size_t c) { sums[c].v = scan(chunks[c], before[c].v, true); });
  return sums[k - 1].v;
}

template <typename R, typename B>
void parallel_scan(const R& r, B& body) {
  detail::Chunks<R> chunks(r);
  if (chunks.n == 0) return;
  const size_t k = chunks.count;
  if (k == 1) return body(chunks[0], final_scan_tag());
  std::vector<std::unique_ptr<B>> sums, finals;
  for (size_t c = 1; c < k; c++) {
    sums.push_back(std::make_unique<B>(body, split()));
    finals.push_back(std::make_unique<B>(body, split()));
  }
  chunks.each(0, k - 1, [&](size_t c) {
    if (c == 0)
      body(chunks[0], final_scan_tag());
    else
      (*sums[c - 1])(chunks[c], pre_scan_tag());
  });
  B* before = &body;
  for (size_t c = 1; c < k; c++) {
    finals[c - 1]->assign(*before);
    sums[c - 1]->reverse_join(*before);
    before = sums[c - 1].get();
  }
  chunks.each(1, k, [&](size_t c) { (*finals[c - 1])(chunks[c], final_scan_tag()); });
  body.assign(*finals[k - 2]);
}

template <typename A, typename B>
void parallel_invoke(const A& a, const B& b) {
  detail::run(2, 1, [&](size_t lo, size_t hi) {
    for (size_t i = lo; i < hi; i++) i ? b() : a();
  });
}

template <typename T>
class combinable {
  std::function<T()> init_;
  T* slots_[detail::kMaxThreads] = {};

 public:
  combinable() = default;
  template <typename F>
  explicit combinable(F init) : init_(std::move(init)) {}
  combinable(const combinable&) = delete;
  combinable& operator=(const combinable&) = delete;
  ~combinable() {
    for (T* p : slots_) delete p;
  }
  T& local() {
    T*& p = slots_[detail::thread_index()];
    if (!p) p = init_ ? new T(init_()) : new T();
    return *p;
  }
  template <typename F>
  void combine_each(F f) {
    for (T* p : slots_)
      if (p) f(*p);
  }
};

// Tasks run at `wait`, which is all Manifold relies on.
class task_group {
  std::mutex mutex_;
  std::vector<std::function<void()>> tasks_;

 public:
  template <typename F>
  void run(F f) {
    std::lock_guard<std::mutex> lock(mutex_);
    tasks_.emplace_back(std::move(f));
  }
  void wait() {
    for (;;) {
      std::vector<std::function<void()>> tasks;
      {
        std::lock_guard<std::mutex> lock(mutex_);
        tasks.swap(tasks_);
      }
      if (tasks.empty()) return;
      detail::run(tasks.size(), 1, [&](size_t lo, size_t hi) {
        for (size_t i = lo; i < hi; i++) tasks[i]();
      });
    }
  }
};

// Only insertion through operator[] is concurrent in Manifold; node-based maps keep the
// references it hands out valid.
template <typename M>
struct LockedInsert : M {
  std::mutex mutex;
  typename M::mapped_type& operator[](const typename M::key_type& key) {
    std::lock_guard<std::mutex> lock(mutex);
    return M::operator[](key);
  }
};
template <typename K, typename V>
using concurrent_map = LockedInsert<std::map<K, V>>;
template <typename K, typename V>
using concurrent_unordered_map = LockedInsert<std::unordered_map<K, V>>;

namespace this_task_arena {
template <typename F>
auto isolate(F&& f) -> decltype(f()) {
  return f();
}
// Only sizes blocks; fixed so results can't depend on the machine.
inline int max_concurrency() { return 16; }
}  // namespace this_task_arena

}  // namespace tbb
