// translay_bergamot.h 的实现：包一层上游的 AsyncService。
//
// 和直接用 AsyncService::translate 的区别：
// - HTML 在调用线程上剥标签，在我们自己的回调里恢复并捕获异常。上游的做法是在翻译线程里恢复，
//   出错会因为异常逃出线程而结束进程。
// - 提交请求时加锁：上游的 requestId_ 自增没有同步，并发调用 translate 有数据竞争。
// - 创建引擎时按顺序建好每个翻译线程的计算图（见 warmUp）。
// - 配置、模型、词表、短表由我们自己按 UTF-8 路径读进内存再交给上游（见 loadBundle）。
// - 同一时刻只允许一个引擎（见 g_engineAlive）。

#include "translay_bergamot.h"

#include <cstring>
#include <exception>
#include <filesystem>
#include <fstream>
#include <future>
#include <memory>
#include <mutex>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <vector>

#include "common/logging.h"
#include "translator/batch.h"
#include "translator/cache.h"
#include "translator/definitions.h"
#include "translator/html.h"
#include "translator/parser.h"
#include "translator/response.h"
#include "translator/response_options.h"
#include "translator/service.h"
#include "translator/translation_model.h"

using marian::bergamot::AlignedMemory;
using marian::bergamot::AsyncService;
using marian::bergamot::HTML;
using marian::bergamot::MemoryBundle;
using marian::bergamot::Response;
using marian::bergamot::ResponseOptions;
using marian::bergamot::TranslationModel;

struct TbEngine {
  // 析构顺序：先 model 后 service。service 析构时等翻译线程退出，之后不会再有线程用 model。
  std::unique_ptr<AsyncService> service;
  std::shared_ptr<TranslationModel> model;
  std::mutex submit;
};

struct TbResult {
  std::vector<std::string> texts;
};

namespace {

// 上游每个 AsyncService 都会注册名为 "general"、"valid" 的全局日志器，析构时才注销，
// 所以两个引擎不能同时存在。这里提前检查，给出清楚的错误；创建和释放也因此串行。
std::mutex g_engineMutex;
bool g_engineAlive = false;

void writeErr(char *err, size_t cap, const char *msg) {
  if (err == nullptr || cap == 0) return;
  size_t n = std::strlen(msg);
  if (n >= cap) {
    n = cap - 1;
    // 不要截在 UTF-8 多字节字符的中间
    while (n > 0 && (static_cast<unsigned char>(msg[n]) & 0xC0) == 0x80) --n;
  }
  std::memcpy(err, msg, n);
  err[n] = '\0';
}

void writeCurrentErr(char *err, size_t cap) {
  try {
    throw;
  } catch (const std::exception &e) {
    writeErr(err, cap, e.what());
  } catch (...) {
    writeErr(err, cap, "unknown C++ exception");
  }
}

// 一段文本的翻译任务：回调在翻译线程里执行，结果通过 promise 交回调用线程。
struct Job {
  std::unique_ptr<HTML> html;  // 只有 HTML 模式才有
  std::promise<std::string> done;
};

// 上游判断文件是否存在时把路径当 UTF-8（Pathie），真正打开却用窄字符流，MSVC 按系统代码页解释，
// 所以只有纯 ASCII 路径两边都对（用户名是中文时 %LOCALAPPDATA% 就不行）。
// 我们自己用宽字符路径打开，读进内存交给上游，上游就不再按路径开这些文件。
std::ifstream openUtf8(const std::string &path) {
  std::ifstream in(std::filesystem::u8path(path), std::ios::binary);
  if (!in) throw std::runtime_error("cannot open " + path);
  return in;
}

std::string readText(const std::string &path) {
  std::ifstream in = openUtf8(path);
  std::ostringstream buffer;
  buffer << in.rdbuf();
  return buffer.str();
}

AlignedMemory readAligned(const std::string &path, size_t alignment) {
  std::ifstream in = openUtf8(path);
  in.seekg(0, std::ios::end);
  const auto size = static_cast<size_t>(in.tellg());
  in.seekg(0, std::ios::beg);
  if (size == 0) throw std::runtime_error("empty file " + path);
  AlignedMemory memory(size, alignment);
  if (!in.read(memory.begin(), static_cast<std::streamsize>(size))) throw std::runtime_error("cannot read " + path);
  return memory;
}

bool endsWith(const std::string &s, const char *suffix) {
  const size_t n = std::strlen(suffix);
  return s.size() >= n && s.compare(s.size() - n, n, suffix) == 0;
}

// 和上游 getMemoryBundleFromConfig 一样的内容和对齐（模型 256，其余 64），只是换了读文件的方式。
// 句子切分的前缀表、质量评估模型不读，配置里没有它们；万一配了，上游会按路径自己读。
MemoryBundle loadBundle(const marian::Options &options) {
  MemoryBundle bundle;
  for (const auto &path : options.get<std::vector<std::string>>("models")) {
    if (!endsWith(path, ".bin")) throw std::runtime_error("only .bin models are supported: " + path);
    bundle.models.push_back(readAligned(path, 256));
  }
  if (options.hasAndNotEmpty("shortlist")) {
    bundle.shortlist = readAligned(options.get<std::vector<std::string>>("shortlist").front(), 64);
  }
  std::unordered_map<std::string, std::shared_ptr<AlignedMemory>> seen;  // 源和目标共用词表时只读一次
  for (const auto &path : options.get<std::vector<std::string>>("vocabs")) {
    if (!endsWith(path, ".spm")) throw std::runtime_error("only .spm vocabs are supported: " + path);
    auto &memory = seen[path];
    if (!memory) memory = std::make_shared<AlignedMemory>(readAligned(path, 64));
    bundle.vocabs.push_back(memory);
  }
  if (bundle.vocabs.size() < 2) throw std::runtime_error("config needs a source and a target vocab");
  return bundle;
}

// 在调用线程上按顺序为每个翻译线程建好计算图。上游在每个线程第一次翻译时才建，
// 几个线程同时建会崩（访问违例；workers=2 时第一次调用就提交多段即可复现）。
// 此时模型还没交给 AsyncService，翻译线程碰不到它，直接用模型自己的批次队列。
void warmUp(TranslationModel &model, size_t workers) {
  std::optional<marian::bergamot::TranslationCache> noCache;
  for (size_t i = 0; i < workers; ++i) {
    auto request = model.makeRequest(i, std::string("Hello."), [](Response &&) {}, ResponseOptions{}, noCache);
    model.enqueueRequest(request);
    marian::bergamot::Batch batch;
    if (model.generateBatch(batch) == 0) throw std::runtime_error("warm-up produced no batch");
    model.translateBatch(i, batch);  // i 就是 AsyncService 里翻译线程的编号
  }
}

}  // namespace

extern "C" {

TB_API uint32_t tb_abi_version(void) { return TB_ABI_VERSION; }

TB_API TbEngine *tb_engine_new(const char *config_path, const char *overrides, size_t workers, char *err,
                               size_t err_cap) {
  try {
    if (config_path == nullptr) throw std::invalid_argument("config_path is null");
    if (workers == 0) throw std::invalid_argument("workers must be at least 1");
    std::lock_guard<std::mutex> lock(g_engineMutex);
    if (g_engineAlive) throw std::runtime_error("another engine is still alive; free it first (one engine per process)");
    // 上游出错默认直接 abort()，改成抛异常，这里才能捕获。全局设置，对之后所有调用都有效。
    marian::setThrowExceptionOnAbort(true);

    // 最后一个参数让配置里的相对路径以配置文件所在目录为准
    auto options = marian::bergamot::parseOptionsFromString(readText(config_path), /*validate=*/true, config_path);
    if (overrides != nullptr && overrides[0] != '\0') options->parse(overrides);

    AsyncService::Config config;
    config.numWorkers = workers;
    config.cacheSize = 0;
    config.logger.level = "off";

    auto engine = std::make_unique<TbEngine>();
    engine->service = std::make_unique<AsyncService>(config);
    // 文件缺失或损坏在这里抛异常。replicas 要等于翻译线程数，和上游 createCompatibleModel 一样。
    engine->model = std::make_shared<TranslationModel>(options, loadBundle(*options), workers);
    warmUp(*engine->model, workers);
    g_engineAlive = true;
    return engine.release();
  } catch (...) {
    writeCurrentErr(err, err_cap);
    return nullptr;
  }
}

TB_API void tb_engine_free(TbEngine *engine) {
  if (engine == nullptr) return;
  std::lock_guard<std::mutex> lock(g_engineMutex);
  try {
    engine->model.reset();
    engine->service.reset();
  } catch (...) {
    // 析构里不该抛；万一抛了也不能穿过 C 接口
  }
  delete engine;
  g_engineAlive = false;
}

TB_API TbResult *tb_translate(TbEngine *engine, const char *const *texts, const size_t *lens, size_t n,
                              uint32_t flags, char *err, size_t err_cap) {
  try {
    if (engine == nullptr) throw std::invalid_argument("engine is null");
    if (n > 0 && (texts == nullptr || lens == nullptr)) throw std::invalid_argument("texts or lens is null");
    if ((flags & ~TB_FLAG_HTML) != 0) throw std::invalid_argument("unknown flags");
    const bool html = (flags & TB_FLAG_HTML) != 0;

    auto result = std::make_unique<TbResult>();
    result->texts.resize(n);

    // 回调持有 Job 的 shared_ptr：即使这里提前返回，翻译线程里的回调也不会用到已释放的内存
    std::vector<std::future<std::string>> futures(n);
    std::exception_ptr first;
    {
      std::lock_guard<std::mutex> lock(engine->submit);
      for (size_t i = 0; i < n; ++i) {
        try {
          if (lens[i] == 0) continue;
          if (texts[i] == nullptr) throw std::invalid_argument("texts[i] is null");
          std::string source(texts[i], lens[i]);

          auto job = std::make_shared<Job>();
          ResponseOptions options;
          if (html) {
            // 在调用线程上剥掉标签，source 变成纯文本；恢复标签要用对齐
            job->html = std::make_unique<HTML>(std::move(source), true);
            options.alignment = true;
          }
          auto future = job->done.get_future();
          // 回调在翻译线程里执行，任何异常都不能逃出去
          auto callback = [job](Response &&response) {
            try {
              if (job->html) job->html->restore(response);
              job->done.set_value(std::move(response.target.text));
            } catch (...) {
              try {
                job->done.set_exception(std::current_exception());
              } catch (...) {
              }
            }
          };
          engine->service->translate(engine->model, std::move(source), callback, options);
          futures[i] = std::move(future);  // 提交成功才等它
        } catch (...) {
          first = std::current_exception();
          break;
        }
      }
    }

    // 已经提交的请求都等完再返回（包括出错的情况），不把活留给翻译线程。错误只报第一个。
    for (size_t i = 0; i < n; ++i) {
      if (!futures[i].valid()) continue;
      try {
        result->texts[i] = futures[i].get();
      } catch (...) {
        if (!first) first = std::current_exception();
      }
    }
    if (first) std::rethrow_exception(first);
    return result.release();
  } catch (...) {
    writeCurrentErr(err, err_cap);
    return nullptr;
  }
}

TB_API size_t tb_result_count(const TbResult *result) { return result == nullptr ? 0 : result->texts.size(); }

TB_API const char *tb_result_text(const TbResult *result, size_t index, size_t *len) {
  if (result == nullptr || index >= result->texts.size()) return nullptr;
  const std::string &s = result->texts[index];
  if (len != nullptr) *len = s.size();
  return s.c_str();
}

TB_API void tb_result_free(TbResult *result) { delete result; }

}  // extern "C"
