/*
 * TransLay 的 Bergamot C 接口，编译成 translay_bergamot.dll，Rust 侧用 LoadLibrary 按需加载。
 *
 * 约定：
 * - 字符串一律 UTF-8。
 * - C++ 异常不会穿过这些函数：出错时返回 NULL，错误信息写进调用方给的 err 缓冲区
 *   （最多 err_cap 字节，含结尾 0；err 为 NULL 或 err_cap 为 0 时不写）。
 *   例外：翻译线程里发生的错误（模型文件损坏等）上游无法捕获，会结束进程。
 * - 引擎内部有 workers 个翻译线程。tb_translate 可以从任意线程调用，多个调用可以同时进行。
 * - 改动任何函数的签名或语义时，TB_ABI_VERSION 加一。
 */
#ifndef TRANSLAY_BERGAMOT_H
#define TRANSLAY_BERGAMOT_H

#include <stddef.h>
#include <stdint.h>

#ifdef TB_BUILDING_DLL
#define TB_API __declspec(dllexport)
#else
#define TB_API __declspec(dllimport)
#endif

#ifdef __cplusplus
extern "C" {
#endif

#define TB_ABI_VERSION 2u

/* 输入是 HTML 片段：去掉标签翻译，再按对齐把标签放回译文。 */
#define TB_FLAG_HTML 1u

typedef struct TbEngine TbEngine;
typedef struct TbResult TbResult;

/* 返回 TB_ABI_VERSION。Rust 侧加载 DLL 后先核对。 */
TB_API uint32_t tb_abi_version(void);

/*
 * 创建引擎：读入模型、词表、短表，并按顺序为每个翻译线程建好计算图（各翻译一句 "Hello."）。
 * 上游是在每个线程第一次翻译时才建，几个线程同时建会崩，所以提前在这里建。
 * 耗时和内存都随 workers 增加；之后的第一次翻译不再额外慢。
 *
 * 一个进程同一时刻只能有一个引擎（上游的日志器是全局的），前一个释放之前再创建会返回错误。
 * 可以从任意线程调用。
 *
 * config_path：模型目录里的 YAML 配置，其中的相对路径以配置文件所在目录为准。
 *              路径里可以有中文等任意字符。
 * overrides：可以为 NULL。一个 YAML 映射，其中的键覆盖配置文件里的同名键，
 *            例如 "mini-batch-words: 256"（不能小于 max-length-break）。
 * workers：翻译线程数，至少 1。
 */
TB_API TbEngine *tb_engine_new(const char *config_path, const char *overrides, size_t workers, char *err,
                               size_t err_cap);

/* 释放引擎：结束翻译线程，释放模型内存。engine 可以为 NULL。调用方保证此时没有进行中的 tb_translate。 */
TB_API void tb_engine_free(TbEngine *engine);

/*
 * 翻译 n 段文本，阻塞到全部完成。
 *
 * 每段作为一个独立的请求提交，段内由上游按句切分；句子按配置里的 mini-batch-words 组成批次，
 * 由翻译线程并行处理。texts[i] 指向第 i 段，长度 lens[i] 字节，不要求以 0 结尾。
 * 空段（长度 0）的译文是空字符串。n 为 0 时返回一个空结果。
 *
 * flags：0 或 TB_FLAG_HTML。
 * 成功返回结果，用 tb_result_free 释放；失败返回 NULL 并写 err。
 */
TB_API TbResult *tb_translate(TbEngine *engine, const char *const *texts, const size_t *lens, size_t n,
                              uint32_t flags, char *err, size_t err_cap);

/* 结果里的段数，等于 tb_translate 的 n。 */
TB_API size_t tb_result_count(const TbResult *result);

/*
 * 第 index 段的译文，以 0 结尾；len 不为 NULL 时写入不含结尾 0 的字节数。
 * 指针在 tb_result_free 之前有效。index 越界返回 NULL。
 */
TB_API const char *tb_result_text(const TbResult *result, size_t index, size_t *len);

/* 释放结果。result 可以为 NULL。 */
TB_API void tb_result_free(TbResult *result);

#ifdef __cplusplus
}
#endif

#endif /* TRANSLAY_BERGAMOT_H */
