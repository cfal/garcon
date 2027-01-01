---
title: "Cấu hình máy chủ"
description: "Tham chiếu các tùy chọn máy chủ và trình thực thi Garcon, biến môi trường, bộ chọn lưu trữ, cờ TLS và thứ tự ưu tiên cấu hình."
---

Các cờ được chỉ định ghi đè biến môi trường không rỗng, và các biến này ghi đè giá trị mặc định. Thư mục gốc cấu hình tương đối được phân giải từ thư mục làm việc của tiến trình. Các ví dụ này giả định tệp nhị phân nằm trên `PATH` của bạn.

## Tùy chọn bộ điều khiển {#controller-options}

```sh
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /srv/repos
```

| Cờ | Môi trường | Mục đích |
| --- | --- | --- |
| `--port` | `GARCON_PORT` | Cổng lắng nghe; `0` chọn một cổng khả dụng |
| `--bind-address` | `GARCON_BIND_ADDRESS` | Địa chỉ mạng để lắng nghe; mặc định là loopback |
| `--base-path` | `GARCON_BASE_PATH` | Đường dẫn gắn runtime cho giao diện, API và WebSocket |
| `--public-url` | `GARCON_PUBLIC_URL` | Địa chỉ cơ sở HTTP(S) bên ngoài cho onboarding và siêu dữ liệu chia sẻ |
| `--with-local-executor`, `--without-local-executor` | `GARCON_LOCAL_EXECUTOR` | Khởi động worker Local được quản lý theo mặc định, hoặc tắt nó để chỉ thực thi từ xa |
| `--executor-binary` | `GARCON_EXECUTOR_BINARY` | Đường dẫn worker Local, mặc định là tệp thực thi nằm cạnh bộ điều khiển |
| Chỉ biến môi trường | `GARCON_MAX_SESSIONS` | Giới hạn phiên dùng chung cho trình thực thi Local và từ xa. Mặc định là 50. Dùng `0` để không giới hạn phiên. Các bước quy trình sẽ chờ đến khi có chỗ. |
| `--disable-auth` | `GARCON_DISABLE_AUTH` | Không cần đăng nhập hay tạo tài khoản. Bất kỳ ai kết nối được với máy chủ đều có toàn quyền truy cập |
| `--trust-proxy` | `GARCON_TRUST_PROXY` | Dùng địa chỉ máy khách được chuyển tiếp cho giới hạn tần suất khi đứng sau [proxy đáng tin cậy](/vi/deployment/#reverse-proxy) |
| `--config-dir` | `GARCON_CONFIG_DIR` | Thư mục gốc cấu hình, mặc định `~/.garcon` |
| `--workspace` | `GARCON_WORKSPACE` | Không gian làm việc của bộ điều khiển có tên nằm dưới thư mục gốc cấu hình |
| `--workspace-dir` | `GARCON_WORKSPACE_DIR` | Chỉ định trực tiếp thư mục không gian làm việc của bộ điều khiển |
| `--project-base-dir` | `GARCON_PROJECT_BASE_DIR` | Ranh giới truy cập hệ thống tệp |

Dùng `garcon-controller --help` để xem danh sách tùy chọn đầy đủ của bản cài đặt. Đường dẫn cơ sở cần khởi động lại, không cần dựng lại tài nguyên. URL công khai của nó phải dùng cùng đường dẫn đó. Bộ chọn không gian làm việc chỉ cấu hình lưu trữ bộ điều khiển, không cấu hình khám phá CLI hay trạng thái worker.

## Tùy chọn trình thực thi {#executor-options}

Bắt đầu với `garcon-executor`. Dùng cùng quy ước thư mục gốc cấu hình và chỉ định rõ `--project-base-dir`. Chọn một hướng: thông tin xác thực trong biến môi trường `GARCON_CONTROLLER_URL` để kết nối ra ngoài, hoặc `--listen <port>` cho listener của worker.

| Tùy chọn | Cách dùng |
| --- | --- |
| `GARCON_CONTROLLER_URL` | URL kết nối bộ điều khiển riêng tư đầy đủ; không phải tùy chọn argv |
| `--listen` | Cổng listener của worker |
| `--bind-address` | Địa chỉ mạng mà worker lắng nghe |
| `--tls-cert`, `--tls-private-key` | Cả hai đều bắt buộc cho TLS listener trực tiếp |
| `--no-tls` | Chủ động dùng đường truyền bên ngoài không mã hóa, cho các triển khai proxy được bảo vệ/mạng riêng tư |
| `--allow-unverified-tls` | Tắt xác minh chứng chỉ bên ngoài cho worker chủ động kết nối; nên dùng chứng chỉ hợp lệ và đáng tin cậy |
| `--advertise-url` / `GARCON_EXECUTOR_ADVERTISE_URL` | Endpoint công khai đầy đủ của worker; không bật TLS cho listener |

Đừng kết hợp tệp TLS với `--no-tls`. Worker chủ động kết nối sẽ từ chối `--no-tls` khi URL bộ điều khiển là `wss:`. Mọi kết nối vẫn yêu cầu xác thực Noise. Xem [quy trình kết nối](/vi/executors/connect/) trước khi soạn định nghĩa dịch vụ.

## Tệp thực thi gốc và môi trường {#native-executables-and-environment}

| Biến môi trường | Tích hợp |
| --- | --- |
| `CLAUDE_BINARY` | Tệp thực thi Claude Code |
| `GARCON_CODEX_CLI` | Tệp thực thi Codex |
| `GARCON_ANTIGRAVITY_BINARY` | CLI Google Antigravity. Nếu chương trình bao chặn các lệnh ACP, hãy chỉ định đường dẫn tuyệt đối đến `agy` trên trình thực thi. |
| `GARCON_ANTIGRAVITY_AUTH_METHOD` | `oauth-personal`, `gemini-api-key` hoặc `agent-platform` (`oauth-personal` bao gồm tài khoản doanh nghiệp) |
| `GEMINI_API_KEY` | Khóa API Antigravity |
| `GARCON_CURSOR_BINARY` | Tệp thực thi Cursor Agent |
| `CURSOR_API_KEY` | Khóa API gốc của Cursor |
| `AMP_BINARY` | Tệp thực thi Amp |
| `FACTORY_BINARY` | Tệp thực thi Factory Droid |
| `GARCON_FX_BINARY` | Tệp thực thi Vercel fx trên trình thực thi đã chọn |
| `GARCON_PI_BINARY`, `PI_BINARY` | Tệp thực thi Pi |
| `PI_CODING_AGENT_DIR` | Cấu hình và dữ liệu Pi, mặc định `~/.pi/agent` |
| `PI_CODING_AGENT_SESSION_DIR` | Thư mục phiên gốc của Pi |
| `GARCON_TERMINAL_SHELL` | Shell của terminal |

Đặt các biến này trên máy thực thi hoặc container. Chúng không cấu hình trình thực thi khác thông qua bộ điều khiển. Hồ sơ nhà cung cấp và đăng nhập gốc của tác nhân có quyền sở hữu riêng; xem [thông tin xác thực giữa các máy](/vi/executors/providers/).

## Khám phá CLI {#cli-discovery}

`--config-dir` chọn thư mục gốc cục bộ. `--runtime controller|executor|auto` chọn vai trò cục bộ đã xác thực. `--executor local|<uuid>` chọn đích thực thi thông qua nguồn gốc đó. ID trình thực thi không phải bộ chọn runtime hay URL HTTP từ xa.

Khi cả hai vai trò đều có endpoint cục bộ, hãy chỉ định rõ một vai trò. Xem [quy tắc kết nối CLI](/vi/cli-reference/#connection-rules) để biết đường dẫn endpoint và cách tự động chọn.

## Tùy chọn trình duyệt {#browser-preferences}

Tùy chọn giao diện và phím tắt là cục bộ theo trình duyệt. Nhà cung cấp, tự động hóa, việc gán trình thực thi và các cài đặt máy chủ khác được chia sẻ theo không gian làm việc của bộ điều khiển hoặc kho cấu hình cho phù hợp. Hãy xem [Tham chiếu cài đặt](/vi/settings/) thay vì cố mã hóa tùy chọn giao diện thành cờ máy chủ.
