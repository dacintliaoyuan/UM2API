# ADR 0003　不对流式读取器设置独立并发上限

长回答持续占用读取名额会让无关请求排队。网关取消独立的流式读取许可池，不再以活跃读取器数量决定下一条请求能否读取。

认证等待、上游限流和单请求的资源边界仍独立生效。断开时及时取消上游工作，见[取消规则](../invariants/stream-cancellation.md)和[并发回归](../../rust/crates/gateway/tests/reader_concurrency.rs)。
