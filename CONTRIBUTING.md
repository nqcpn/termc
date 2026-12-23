# Contributing to Termc

感谢你对 Termc 的关注与贡献！

## 开发流程（GitHub Flow）

1. Fork 本仓库并克隆到本地。
2. 从 `main` 分支创建短期工作分支，命名建议：
   - `feat/<简短描述>`：新功能
   - `fix/<简短描述>`：Bug 修复
   - `refactor/<简短描述>`：重构
   - `docs/<简短描述>`：文档更新
   - `chore/<简短描述>`：构建、CI、依赖维护
3. 提交代码时建议遵循 [Conventional Commits](https://www.conventionalcommits.org/) 规范，例如：
   - `feat(sftp): support renaming remote files`
   - `fix(ssh): preserve custom port in known_hosts check`
4. 提交 Pull Request 到 `main` 分支（默认使用 Squash and merge 合并）。

## 提交前检查

请在发起 PR 前确保本地通过以下检查（与 CI 保持一致）：

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
```

## 反馈问题与建议

- 发现 Bug 请使用 **Bug Report** 模板，尽量附上系统版本、复现步骤和相关日志。
- 功能建议请使用 **Feature Request** 模板，说明使用场景与预期效果。
