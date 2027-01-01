---
title: "Tham chiếu CLI"
description: "Các tùy chọn bộ điều khiển, trình thực thi và garcon-cli, cú pháp lệnh và ví dụ."
---

`garcon-cli` điều khiển các cuộc trò chuyện Garcon thông thường qua một máy chủ đang chạy. Cuộc trò chuyện được bắt đầu hoặc tiếp tục từ CLI vẫn hiển thị trong SPA cùng các công cụ, yêu cầu cấp quyền, bản ghi hội thoại, hàng đợi và điều khiển Dừng của chúng. Script có thể yêu cầu phê duyệt trong lượt bắt đầu từ CLI. Chỉ người dùng trình duyệt mới có thể quyết định. Khi bật xác thực, họ phải đăng nhập trước.

Các ví dụ dùng tên của các tệp nhị phân gốc: `garcon-controller`, `garcon-executor` và `garcon-cli`. Các gói phát hành phân phối chúng trong `bin/`; lệnh `bun run rust:build` từ bản checkout đặt chúng vào `target/release/`. Không tệp nào trong số đó cần Bun khi chạy. `garcon-controller` chạy `garcon-executor` nằm cạnh nó làm trình thực thi Local của nó; cùng tệp nhị phân đó là worker từ xa.

## Trình đánh giá Python {#python-evaluator}

Bộ điều khiển đánh giá [quy trình](workflow-engine.md) ngay cả khi Local bị tắt. Trình thực thi gốc đánh giá [script trò chuyện](garcon-script.md) và script phát tín hiệu. Trình đánh giá được tích hợp vào cả hai máy chủ, kể cả [trình thực thi Linux độc lập](executor/static-linux.md). Bạn không cần cài một trình đánh giá riêng hay Python hệ thống.

Với mỗi lượt đánh giá, máy chủ khởi động một bản sao mới, bị giới hạn của tệp thực thi của chính nó với đối số riêng tư duy nhất `--script-worker`. Garcon cung cấp yêu cầu qua đầu vào tiêu chuẩn riêng tư và đọc phản hồi từ đầu ra tiêu chuẩn. Hãy để chế độ này cho Garcon. Chạy `garcon-controller --licenses` hoặc `garcon-executor --licenses` để hiển thị thông báo bên thứ ba.

Nếu việc đánh giá không khả dụng, hãy kiểm tra checksum và quyền của tệp thực thi trên máy chủ bị ảnh hưởng. Xác nhận dịch vụ có thể khởi chạy tệp thực thi của chính nó và áp dụng cô lập tiến trình. Khởi động lại máy chủ bị ảnh hưởng sau khi sửa để lặp lại phép thử. Với script trò chuyện và tín hiệu, hãy kiểm tra thêm độ sẵn sàng của trình thực thi và kết nối bulk. Hãy xem lại mọi tác động chưa rõ trước khi thử lại.

## Cấu hình máy chủ {#server-configuration}

```bash
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /path/to/repos
```

Các tùy chọn phổ biến và biến môi trường:

- `GARCON_PORT` / `--port`: cổng lắng nghe. Dùng `0` cho một cổng ngẫu nhiên.
- `GARCON_BIND_ADDRESS` / `--bind-address`: địa chỉ bind của máy chủ.
- `GARCON_BASE_PATH` / `--base-path`: đường dẫn gắn URL cho ứng dụng web, API và WebSocket. Mặc định là đường dẫn gốc của origin; cần khởi động lại, không cần dựng lại.
- `GARCON_PUBLIC_URL` / `--public-url`: URL cơ sở HTTP(S) bên ngoài cho việc onboarding trình thực thi và siêu dữ liệu trang chia sẻ. Đường dẫn của nó phải khớp với đường dẫn cơ sở đã cấu hình.
- `GARCON_LOCAL_EXECUTOR` / `--with-local-executor`, `--without-local-executor`: bộ điều khiển có chạy Local như một tiến trình con `garcon-executor` được quản lý hay không (mặc định bật). Nếu không, Local được liệt kê là không khả dụng và cuộc trò chuyện chạy trên trình thực thi từ xa.
- `GARCON_EXECUTOR_BINARY` / `--executor-binary`: tệp nhị phân worker Local (mặc định: `garcon-executor` nằm cạnh bộ điều khiển; không tìm trong `PATH`). Thiếu tệp nhị phân sẽ làm khởi động thất bại.
- `GARCON_MAX_SESSIONS` đặt giới hạn tổng số phiên trên toàn bộ các trình thực thi Local và từ xa của bộ điều khiển. Mặc định là 50. Đặt thành `0` để không giới hạn phiên. [Các bước quy trình](workflow-engine.md#session-capacity) chỉ chờ khi chúng cần bắt đầu một phiên tác nhân mới. Tiếp tục một phiên hiện có bỏ qua kiểm tra này.
- `GARCON_TRUST_PROXY` / `--trust-proxy`: dùng `X-Forwarded-For` và `X-Real-IP` cho địa chỉ máy khách trong giới hạn tần suất. Chỉ đặt nó khi đứng sau một proxy ghi đè các header đó.
- `GARCON_CONFIG_DIR` / `--config-dir`: thư mục cấu hình gốc. Mặc định là `~/.garcon` lấy từ `HOME`; Windows dùng `%USERPROFILE%\.garcon` và bỏ qua `HOME`.
- `GARCON_WORKSPACE` / `--workspace`: không gian làm việc có tên dưới thư mục cấu hình.
- `GARCON_WORKSPACE_DIR` / `--workspace-dir`: chỉ định trực tiếp thư mục không gian làm việc của bộ điều khiển.
- `GARCON_PROJECT_BASE_DIR` / `--project-base-dir`: ranh giới truy cập hệ thống tệp.
- `GARCON_TERMINAL_SHELL`: shell được dùng cho các phiên terminal.
- `CLAUDE_BINARY`, `AMP_BINARY`, `FACTORY_BINARY`: ghi đè CLI gốc.
- `GARCON_CODEX_CLI`: tệp thực thi Codex trên trình thực thi này, kể cả đăng nhập thiết bị. Mặc định là `codex` trên `PATH` của dịch vụ (`codex.exe` trên Windows). App-server yêu cầu Codex 0.180.0 trở lên.
- `GARCON_CURSOR_BINARY`: ghi đè CLI Cursor Agent.
- `GARCON_FX_BINARY`: ghi đè CLI tác nhân lập trình Vercel fx trên trình thực thi đã chọn. Mặc định là `fx` trên PATH. Xem [Vercel fx](fx.md).
- `CURSOR_API_KEY`: khóa API Cursor Agent cho các phiên gốc.
- `GARCON_ANTIGRAVITY_BINARY`: ghi đè CLI Antigravity (`agy`); mặc định là `agy` trên `PATH`. Nếu chương trình bao chặn các lệnh ACP, hãy đặt biến này thành đường dẫn tuyệt đối đến tệp thực thi `agy` trên trình thực thi.
- `GARCON_ANTIGRAVITY_AUTH_METHOD`: phương thức đăng nhập Antigravity: `oauth-personal`, `gemini-api-key` hoặc `agent-platform`. Mặc định là `gemini-api-key` khi `GEMINI_API_KEY` được đặt, nếu không thì là `oauth-personal`. `oauth-business` không còn được hỗ trợ; dùng `oauth-personal` cho tài khoản doanh nghiệp.
- `GEMINI_API_KEY`: khóa API Gemini cho các phiên Antigravity. Xem [Antigravity](antigravity.md).
- `GARCON_PI_BINARY` / `PI_BINARY`: tệp thực thi Pi trên trình thực thi này. Trò chuyện, truy vấn đơn lẻ và khám phá mô hình đều dùng cùng ghi đè đó hoặc `pi` trên `PATH` của dịch vụ. CLI tham chiếu là Pi 1.12.0; Garcon không cài SDK Pi.
- `PI_CODING_AGENT_DIR`: thư mục cấu hình và dữ liệu của Pi trên trình thực thi này (mặc định: `~/.pi/agent`).
- `PI_CODING_AGENT_SESSION_DIR`: ghi đè tùy chọn chỉ cho thư mục phiên.

Với Codex và Pi, tên tệp thực thi không kèm đường dẫn dùng `PATH`. Một đường dẫn tương đối như `./tools/codex` tương đối với thư mục làm việc của dịch vụ trình thực thi, không phải dự án cuộc trò chuyện hay thư mục đăng nhập.

Wrapper Pi phải chờ `pi --list-models` kết thúc trước khi thoát. Wrapper và tiện ích mở rộng nên dừng các trình phụ trợ của chúng trước khi trở về. Trên POSIX, Garcon dừng nhóm tiến trình của Pi, nhưng không dừng các trình phụ trợ đã rời nhóm. Trên Windows, Garcon không thể dừng đáng tin cậy một trình phụ trợ sau khi tiến trình cha của nó thoát. Trên cả hai nền tảng, một trình phụ trợ còn sống giữ đầu ra tiêu chuẩn hoặc lỗi tiêu chuẩn của Pi mở có thể làm việc khám phá hết thời hạn sau 20 giây.

Chạy `garcon-controller --help` để xem danh sách tùy chọn máy chủ đầy đủ.

Cờ truyền trực tiếp được ưu tiên hơn biến môi trường; giá trị môi trường không rỗng được ưu tiên hơn mặc định. Bộ điều khiển, trình thực thi và CLI dùng chung `--config-dir` / `GARCON_CONFIG_DIR`, mặc định là `~/.garcon`. Thư mục gốc tương đối được phân giải từ thư mục làm việc của tiến trình. Tùy chọn không gian làm việc chỉ cấu hình lưu trữ bộ điều khiển, không cấu hình khám phá CLI hay lưu trữ trình thực thi.

## Triển khai với tiền tố đường dẫn {#path-prefix-deployments}

Một ứng dụng đã dựng sẵn hoạt động tại `/`, `/garcon/` hoặc một đường dẫn gắn lồng nhau như `/tools/garcon/`. Cấu hình bộ điều khiển khi khởi động:

```bash
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

Tiền tố phải bắt đầu bằng `/` và chỉ chứa các chữ cái, chữ số, dấu chấm, dấu gạch nối, dấu gạch dưới, dấu ngã không bị thoát và các dấu phân cách `/`. Các phân đoạn rỗng và dấu chấm bị từ chối. Một dấu gạch chéo cuối duy nhất được chuẩn hóa; `/` chọn đường dẫn gắn gốc. Đường dẫn gắn không có dấu gạch chéo cuối chuyển hướng sang URL có dấu gạch chéo cuối, giữ nguyên truy vấn. Các yêu cầu ngoài đường dẫn gắn đã cấu hình trả về 404.

Phục vụ bản build production qua Garcon, không qua `vite preview` hay một máy chủ tĩnh thông thường: Garcon cung cấp đường dẫn gắn runtime trong phần khởi động HTML. Tài nguyên có hàm băm được phục vụ nguyên vẹn.

Reverse proxy phải giữ nguyên tiền tố và chuyển tiếp nâng cấp WebSocket cùng giao thức con cho cả `/ws` và `/ws/browser-preview`. Cho phép hai kết nối đồng thời cho mỗi máy khách đang xem. Nếu trò chuyện hoạt động nhưng xem trước trình duyệt cứ kết nối lại, hãy kiểm tra tuyến thứ hai và header nâng cấp của nó. Không ghi header vào nhật ký truy cập vì chúng mang xác thực và ticket dùng một lần.

Ví dụ, một `location /tools/garcon/` của nginx với `proxy_pass http://127.0.0.1:8080` (không có dấu gạch chéo cuối) chuyển tiếp đường dẫn gốc. Đừng cắt bỏ tiền tố hay viết lại thân phản hồi. Header chuyển tiếp không bao giờ quyết định đường dẫn gắn. Hãy cấu hình scheme và máy chủ bên ngoài bằng `--public-url` khi TLS kết thúc ở phía trước.

Đường dẫn gắn áp dụng cho HTTP công khai và WebSocket, không áp dụng cho endpoint CLI riêng tư. Gateway CLI riêng tư của trình thực thi và listener độc lập của nó không thay đổi. Các triển khai giả định một bản cài đặt Garcon cho mỗi máy chủ/nguồn gốc; tiền tố URL không cô lập bộ nhớ trình duyệt. Khi chuyển một bản cài đặt hiện có sang tiền tố khác, hãy đóng các tab của nó và xóa đăng ký service worker cùng dữ liệu trang web cũ trước khi mở lại. Việc này cũng xóa tùy chọn và bản nháp cục bộ trong trình duyệt, nhưng không xóa cuộc trò chuyện trên máy chủ.

## Kết nối trình thực thi {#executor-connections}

Đặt `--base-path /garcon` cùng `--public-url https://controller.example.com/garcon/` (hoặc các biến môi trường tương ứng) trên một bộ điều khiển đứng sau proxy. Cờ được ưu tiên; đường dẫn cơ sở được giữ lại khi tạo `wss://controller.example.com/garcon/executor/<id>`. Nếu không có cấu hình, Garcon sẽ cố gắng đề xuất URL dựa trên `Host` đã được kiểm tra hợp lệ và scheme HTTP(S) thực tế của yêu cầu quản trị đã xác thực. Header chuyển tiếp không được dùng. Điều này không thể suy ra việc kết thúc TLS bên ngoài hay viết lại đường dẫn của proxy: hãy cấu hình rõ những điều đó. URL đầy đủ được lưu thủ công của một trình thực thi ghi đè mặc định được tạo. Không có URL ví dụ nào được tạo, và thao tác Sao chép bị tắt cho địa chỉ không dùng được hoặc WS khi không có lựa chọn bỏ qua TLS được chỉ định rõ. Việc thay đổi cơ sở công khai không xoay bí mật trình thực thi. Chỉnh sửa chính sách TLS giữ nguyên URL công khai được kế thừa. Trong yêu cầu PATCH kết nối, bỏ qua `connectionUrl` để giữ địa chỉ và bí mật hiện tại; một URL được chỉ định rõ đặt giá trị ghi đè. Đổi chiều kết nối cần một URL được chỉ định rõ.

Thêm trình thực thi từ hộp thoại Trình thực thi hoặc các lệnh quản lý CLI bên dưới. Với một trình thực thi kết nối đến bộ điều khiển, hãy cung cấp URL đầy đủ được tạo qua `GARCON_CONTROLLER_URL`. Dùng tệp môi trường dịch vụ riêng tư hoặc trình quản lý bí mật, không dùng phép gán trực tiếp trong lịch sử shell. Ví dụ, đọc một tệp quyền 0600 vào môi trường:

```bash
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" --project-base-dir /path/to/repos
```

Giá trị là một URL `wss://...#secret=...`. `--connect` không còn được chấp nhận. Worker đọc và xóa biến này khỏi môi trường trước khi runtime khởi động, rồi loại giá trị của nó khỏi môi trường tiến trình con của nhà cung cấp và PTY. PTY nhận rõ một biến rỗng vì trình khởi chạy gốc của chúng kế thừa các biến bị bỏ qua khỏi phần ghi đè môi trường của nó. Môi trường ban đầu vẫn có thể bị tiến trình đặc quyền kiểm tra hoặc được chẩn đoán giữ lại.

Với một bộ điều khiển kết nối đến worker, hãy khởi động một listener TLS:

```bash
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /path/to/repos
```

Thay vào đó, hãy dùng `--no-tls` thay cho cả hai cờ TLS khi đứng sau một proxy TLS được kiểm soát truy cập, hoặc trên một mạng riêng đáng tin cậy. Đừng bao giờ kết hợp các chế độ. Cặp chứng chỉ/khóa không đầy đủ, không đọc được, không hợp lệ hoặc không khớp sẽ làm khởi động thất bại. Chứng chỉ được tải khi khởi động; hãy khởi động lại worker để tải các tệp đã gia hạn.

`--advertise-url wss://worker.example.com/executor` đặt endpoint công khai đầy đủ; nó ghi đè `GARCON_EXECUTOR_ADVERTISE_URL` và không thay đổi TLS của listener. Đường dẫn proxy và chuỗi truy vấn được giữ nguyên. Đầu ra khởi động thông thường không chứa bí mật. Dùng lệnh sau để hiện thông tin xác thực listener hiện có, rồi dán nó vào trình soạn thảo:

```bash
garcon-executor connection-url --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com/executor
```

Lệnh này không khởi động worker, không tạo hay xoay thông tin xác thực. Stdout của nó là nhạy cảm. Thay địa chỉ bind wildcard bằng một tên máy chủ truy cập được. URL hiện `ws:` yêu cầu `--no-tls`; một worker chủ động kết nối cũng cần `--no-tls` cho URL bộ điều khiển `ws:`, và từ chối cờ đó với URL bộ điều khiển `wss:`.

Một bộ điều khiển và một trình thực thi có thể chạy đồng thời dưới cùng thư mục gốc cấu hình. Mỗi vai trò giữ lease riêng của nó; hai bộ điều khiển hoặc hai worker không thể dùng chung lưu trữ của cùng một vai trò. Dữ liệu không gian làm việc của bộ điều khiển và dữ liệu worker tách biệt, nên việc chuyển vai trò không ghi đè lên nhau. Thông tin xác thực worker và dữ liệu nhà cung cấp nằm dưới `<config-dir>/executor`; thư mục này được dành riêng cho lưu trữ trình thực thi, không phải không gian làm việc của bộ điều khiển. Dùng các thư mục gốc riêng cho worker độc lập. Lưu trữ worker mặc định hiện có không thay đổi. Thay `--workspace-dir /root/executor` cũ bằng `--config-dir /root`, không phải `--config-dir /root/executor`. Với thư mục dữ liệu tùy chỉnh, hãy chuyển nội dung của nó vào dưới thư mục `executor` của thư mục gốc mới trong khi worker đã dừng.

Cấu hình quy tắc CLI cho trình thực thi trên bộ điều khiển dưới **Cài đặt > Máy chủ > Trình thực thi**. Liên kết **Quyền** của mỗi dòng từ xa mở quy tắc Script và quy tắc CLI của nó. Mặc định tích hợp cho worker mới là quy tắc CLI Tắt, và mục **Mặc định** trong phần cài đặt này quy định các quyền ban đầu của trình thực thi mới. Chỉ đọc cho phép siêu dữ liệu cuộc trò chuyện, bản ghi hội thoại, đọc ticket và đọc lịch chạy. Đặc quyền cho phép mọi thao tác ngoại trừ Bảo trì không gian làm việc và tắt quản trị trình thực thi. Quản trị cho phép mọi thao tác. Tùy chỉnh đặt từng thao tác thành Cho phép hoặc Từ chối. Chọn phạm vi độc lập cho Script và CLI. **Chỉ trình thực thi này** giới hạn đích, danh sách và tìm kiếm trong nguồn gốc đã xác thực. **Truy cập trực tiếp các trình thực thi khác** thêm ID cuộc trò chuyện hoặc trình thực thi đã biết trên bất kỳ trình thực thi nào, kể cả Local. **Mọi trình thực thi, bao gồm tìm kiếm dùng chung** cũng bao gồm danh sách và tìm kiếm trên các trình thực thi và lịch chạy dùng chung. Local dùng CLI vận hành riêng tư của bộ điều khiển và không có quy tắc từ xa hay công tắc quản trị. Sau đó một shell thông thường trên worker đó có thể dùng cùng thư mục gốc, mà không cần UUID của runtime:

```bash
GARCON_CONFIG_DIR="$HOME/.garcon" garcon-cli list agents
# Explicit flags override the environment:
garcon-cli --config-dir "$HOME/.garcon" --runtime executor list agents
```

**Cho phép quản trị trình thực thi** là một công tắc riêng và mặc định tắt. Nó không có tác dụng khi quy tắc CLI đang Tắt. Khi cấp quyền quản trị, bạn tin cậy giao cho tài khoản hệ điều hành của worker cấu hình trình thực thi, thông tin xác thực kết nối và việc gán các hồ sơ nhà cung cấp hiện có cho Local hoặc các trình thực thi khác. Nó không thể thay đổi quyền CLI hay Script. Việc tắt một trong hai quyền sẽ hủy lease ủy quyền CLI cũ mà không dừng worker hay các tác nhân đang chạy của nó. Thông tin xác thực nhà cung cấp đã được tiết lộ cho một worker không thể thu hồi chỉ bằng cách bỏ gán hồ sơ.

Terminal và tiến trình con của nhà cung cấp do worker khởi chạy kế thừa thư mục gốc cấu hình và `GARCON_RUNTIME=executor`. Shell thông thường mặc định chọn tự động, được mô tả bên dưới. Một quyền áp dụng cho tài khoản hệ điều hành của worker, không áp dụng cho một cuộc trò chuyện hay script riêng lẻ. Một tài khoản có các quyền phù hợp và phạm vi mọi trình thực thi có thể thực thi tác nhân và trả lời quyền nhà cung cấp trên các máy chủ khác. Một sandbox của nhà cung cấp có thể từ chối độc lập quyền truy cập endpoint CLI cục bộ.

Mọi kết nối trình thực thi đều yêu cầu [mã hóa Noise NNpsk0](./executor/transport.md) trên cả `ws:` và `wss:`. Mô-đun `noise_ws` bằng Rust trong `garcon-link` thương lượng khóa mới mỗi lần kết nối lại. Garcon xác thực kết nối mới trước khi trao đổi lưu lượng ứng dụng. Không có phương án dự phòng văn bản thuần. Hãy nâng cấp bộ điều khiển và mọi worker cùng lúc. Các bài kiểm thử vector, tương tác và tích hợp không thay thế một cuộc kiểm toán bảo mật.

Các trình thực thi từ xa dùng hai socket tới cùng URL đã cấu hình: điều khiển chính và lưu lượng bulk phụ thuộc. Proxy phải cho phép cả hai lần nâng cấp đồng thời. Mất kết nối bulk không dừng các lượt gốc hay đánh dấu một kết nối chính khỏe mạnh là ngoại tuyến. Cột `BULK` trong danh sách trình thực thi và bảng chi tiết hiển thị riêng trạng thái kết nối bulk. Nội dung Tệp, hầu hết thao tác Git, nhập lịch sử và các thao tác CLI lớn chờ tối đa 20 giây cho kết nối bulk trong thời hạn hiện có của chúng; chúng không bao giờ tự động chuyển về Local hay kết nối chính. Ngữ cảnh CLI, biên nhận lượt, Dừng và quyết định quyền vẫn ở kết nối chính với giới hạn RPC được mã hóa 64 KiB. Đầu ra biên nhận thành công quá lớn được rút ngắn còn phần cuối kèm thông báo và `completeness: best-effort`; kết quả cuối và bản ghi hội thoại được lưu giữ vẫn nguyên vẹn. Các thao tác được chuyển tiếp khác giữ giới hạn yêu cầu 1 MiB và phản hồi 8 MiB. Một phản hồi thao tác thay đổi không thể gửi đến vẫn là kết quả chưa chắc chắn, không phải quyền để thử lại. Xem [Truyền tải trình thực thi](./executor/transport.md).

Việc xác minh chứng chỉ WSS được bật theo mặc định. **Cho phép chứng chỉ TLS chưa được xác minh** trong trình soạn thảo của một trình thực thi gọi ra ngoài, hoặc `--allow-unverified-tls` trên một worker chủ động kết nối, chỉ tắt việc xác minh chứng chỉ TLS bên ngoài. Noise vẫn yêu cầu bí mật chung. Kết nối không dùng TLS yêu cầu hộp kiểm riêng **Cho phép kết nối không có TLS (ws://)** hoặc cờ `--no-tls`. Siêu dữ liệu HTTP và thời gian lưu lượng vẫn hiển thị khi không có TLS bên ngoài; Noise bảo vệ dữ liệu thực thi, không bảo vệ giao diện trình duyệt hay các tuyến HTTP khác.

Nâng cấp bộ điều khiển và worker cùng lúc. Cấu hình trình thực thi và payload quản lý giờ dùng `noTls`, thay thế `allowInsecureDevelopment`; các mục trình thực thi đã lưu phải dùng trường mới trước khi khởi động. Các cờ khởi động cũ bị từ chối, không được coi là bí danh. Cấu hình TLS HTTP chung của bộ điều khiển không thay đổi.

URL kết nối là thông tin xác thực. Phần `#secret` của chúng được loại bỏ trước khi kết nối tới endpoint thực thi, không bao giờ được gửi trong header HTTP, chuỗi truy vấn hay giao thức con WebSocket của lần nâng cấp. API quản lý đã xác thực vẫn mang mô tả đầy đủ; hãy bảo vệ quyền truy cập từ trình duyệt tới bộ điều khiển bằng HTTPS hoặc một mạng riêng đáng tin cậy. Giữ URL riêng tư: nội dung clipboard, lịch sử shell, đối số tiến trình và đầu ra onboarding đã ghi lại có thể tiết lộ nó cục bộ. Thông tin xác thực listener đã lưu và cấu hình trình thực thi của bộ điều khiển cần quyền truy cập tệp giới hạn cho tài khoản vận hành. Dùng một bí mật ngẫu nhiên 32 byte độc lập cho mỗi trình thực thi; mật khẩu do người chọn không được hỗ trợ. Khi bị xâm nhập, hãy cô lập truy cập mạng và thu hồi quyền CLI của không gian làm việc trước. Việc tắt một trình thực thi hoặc thay đổi kết nối của nó yêu cầu không có công việc nào đang chạy; hãy dừng công việc gốc khi cần, rồi tắt nó và thay thông tin xác thực của nó trên cả hai đầu trước khi kết nối lại. Xem [thu hồi thông tin xác thực](./security.md#connection-credentials-and-revocation). Chẩn đoán kết nối thông thường và phản hồi danh sách trình thực thi bỏ qua thông tin xác thực.

## Quản lý trình thực thi {#executor-management}

`garcon-cli executor` cấu hình bộ điều khiển đang chạy. Nó không cài đặt hay khởi động tiến trình worker. Hãy chạy `garcon-executor` với `GARCON_CONTROLLER_URL` hoặc `--listen <port>` để khởi động một worker. Mọi lệnh hoạt động qua HTTP trực tiếp tới bộ điều khiển và một gateway trình thực thi được ủy quyền. Hãy dùng cùng các bộ chọn `--config-dir` và `--runtime` đã chỉ định khi theo dõi một thao tác thay đổi.

```bash
garcon-cli executor list --json
garcon-cli executor create --label 'Build executor' --direction executor-connects \
  --advertise-url 'wss://controller.example.com/executor/{executorId}' --json
garcon-cli executor connection <executor-id> --output ./worker-connection.txt
garcon-cli executor create --label 'Listening worker' --direction controller-connects \
  --connection-url - < ./listener-connection.txt
garcon-cli executor update <executor-id> --label 'Build worker'
garcon-cli executor wait <executor-id> --ready --timeout 60 --json
garcon-cli executor providers --json
garcon-cli executor assign-provider <executor-id> --provider existing-profile
garcon-cli executor unassign-provider <executor-id> --provider existing-profile
garcon-cli executor disable <executor-id>
garcon-cli executor enable <executor-id>
garcon-cli executor delete <executor-id>
```

ID trình thực thi là UUID; nhãn không phải bộ chọn. Nhãn mới và tên đổi phải là duy nhất, bỏ qua chữ hoa/thường và khoảng trắng bao quanh, kể cả với trình thực thi đã tắt; `Local` được dành riêng. Các bản trùng hiện có vẫn đọc được và có thể được đổi tên. `show`, `wait` và việc gán nhà cung cấp cũng chấp nhận `local`. Việc gán nhà cung cấp dùng đúng ID hồ sơ hiện có; nó không tạo hồ sơ, không nhận khóa API và không thay đổi đăng nhập gốc. Danh sách quản lý `providers` hiển thị mọi hồ sơ hiện có và ID trình thực thi được gán của chúng, khác với danh mục thực thi theo phạm vi trình thực thi từ `list providers`.

Việc tạo theo chiều vào kế thừa URL công khai của bộ điều khiển theo mặc định. `--advertise-url` tùy chọn cung cấp một giá trị ghi đè theo từng trình thực thi, truy cập được và không chứa bí mật; chuỗi `{executorId}` nguyên văn được mở rộng một cách nguyên tử trước khi lưu, giữ nguyên đường dẫn proxy và chuỗi truy vấn tùy ý. URL được tạo không được lưu. Các yêu cầu trên listener web có thể quay lại dùng Host đã được kiểm tra hợp lệ của chúng làm gợi ý. Địa chỉ máy chủ và cổng HTTP nội bộ của listener CLI riêng tư không phải một địa chỉ công khai. Các yêu cầu CLI được chuyển tiếp không có Host công khai: nếu không có giá trị ghi đè được chỉ định, chúng yêu cầu `GARCON_PUBLIC_URL` / `--public-url` trên bộ điều khiển, cho cả việc tạo lẫn việc hiện `connection`. Nếu không, chúng thất bại với lỗi cấu hình thay vì trả về một địa chỉ tổng hợp. Việc tạo theo chiều ra lấy URL thông tin xác thực đầy đủ của worker đang lắng nghe. CLI chỉ in ID mới; phản hồi API tạo đã xác thực cũng chứa mô tả kết nối nhạy cảm được dùng cho onboarding trong trình duyệt. Việc lưu cấu hình không khẳng định worker đã sẵn sàng; hãy dùng lệnh chờ độ sẵn sàng có giới hạn riêng. Lệnh chờ đó thử lại các lỗi đọc tạm thời trong thời hạn ban đầu của nó, nhưng dừng khi mất thẩm quyền, bộ điều khiển thay đổi, phản hồi sai định dạng, hoặc trình thực thi bị thiếu hay bị tắt.

`update` chấp nhận thay đổi nhãn hoặc kết nối. Chỉnh sửa kết nối yêu cầu đầy đủ `--connection-url`, `--direction` và `--no-tls true|false` được chỉ định rõ. `--allow-unverified-tls true|false` chỉ áp dụng cho TLS theo chiều ra. Không lựa chọn bỏ qua TLS nào tắt xác thực Noise. Việc thay đổi đầu nối của một trình thực thi đang hoạt động hoặc xóa nó có thể thất bại với xung đột đang sử dụng; không lệnh nào cưỡng chế dừng công việc. Việc xóa để các tham chiếu đã lưu không khả dụng và không xóa dữ liệu worker.

URL kết nối là bí mật. `connection` hiện rõ một URL; `--output` ghi một tệp riêng tư mới một cách nguyên tử và từ chối ghi đè. `--connection-url -` chấp nhận một URL UTF-8 có giới hạn từ stdin để nó không cần xuất hiện trong đối số tiến trình. Tránh ghi lại đầu ra hiện trong bản ghi hội thoại của tác nhân. Đầu ra list/create/update thông thường bỏ qua thông tin xác thực. Việc gán nhà cung cấp có thể tiết lộ thông tin xác thực của một hồ sơ cho việc thực thi sau đó trên đích; việc gỡ nó không thu hồi các khóa đã tiết lộ.

Người gọi từ xa cần quyền truy cập CLI thông thường của không gian làm việc để liệt kê trình thực thi đã che thông tin, và quyền quản trị riêng cho các thao tác quản trị và danh sách gán nhà cung cấp toàn cục. Hãy thay đổi quy tắc CLI và quản trị từ liên kết **Quyền** của một trình thực thi từ xa dưới **Cài đặt > Máy chủ > Trình thực thi**. Các cờ quyền cũ chỉ áp dụng trên listener riêng tư của bộ điều khiển trước khi lưu một chính sách được chỉ định rõ. Một bên gọi có thể đổi tên trình thực thi của chính nó, nhưng phải dùng bộ điều khiển hoặc một trình thực thi được ủy quyền khác để thay đổi kết nối, tắt nó hoặc xóa nó. Worker mới không thể tự khởi tạo quyền của chính chúng.

Các yêu cầu thao tác thay đổi không được thử lại tự động. Hết thời hạn, CLI bị gián đoạn, phản hồi không hợp lệ hoặc lỗi máy chủ sau khi gửi đi có thể nghĩa là việc lưu đã thành công. Việc kiểm tra hợp lệ xác định và các lần từ chối trước khi gửi giữ nguyên lỗi ban đầu của chúng. Hãy kiểm tra trình thực thi/việc gán nhà cung cấp trước khi thử lại, đặc biệt là việc tạo, vốn tạo một UUID mới cho mỗi yêu cầu. `--json` phát ra một kết quả JSON; chẩn đoán được ghi ra stderr. Ctrl-C thoát với mã 130 mà không khẳng định đã hoàn tác. Một đích ngoại tuyến vẫn có thể được cấu hình qua đầu kết nối CLI vẫn hoạt động.

## Đích thực thi {#execution-targets}

`--executor local|<uuid>` chọn nơi một cuộc trò chuyện mới chạy. Nó cũng giới hạn phạm vi các danh mục `list` (trừ prompt và script của toàn không gian làm việc) và `lookup-native-session`. Việc bỏ qua giữ mặc định của nguồn gốc đã xác thực: Local qua bộ điều khiển, hoặc trình thực thi gốc qua gateway của nó. Việc chọn cần quyền truy cập CLI thông thường của không gian làm việc, không cần quyền quản trị trình thực thi.

```bash
garcon-cli executor list --json
garcon-cli list models --executor <executor-id> --agent codex --json
garcon-cli start-async --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes'
garcon-cli --runtime executor start --executor local --cwd /srv/controller-project \
  --agent codex --model <model-id> 'Review the controller project'
garcon-cli lookup-native-session <native-session-id> --executor <executor-id>
```

`--runtime` chọn nguồn gốc đã xác thực; `--executor` không bao giờ thay đổi kết nối đó hay thẩm quyền của nó. Việc phân giải mô hình/nhà cung cấp và tạo cuộc trò chuyện dùng cùng đích đã chọn. Các đích không xác định hoặc không khả dụng sẽ thất bại mà không tự động chuyển sang trình thực thi khác.

Các lệnh bắt đầu xuyên trình thực thi yêu cầu một `--cwd` tuyệt đối được chỉ định rõ trên trình thực thi đích. CLI gửi nó nguyên vẹn, kể cả đường dẫn ổ đĩa/UNC của Windows; nó không mở rộng `~`, chuẩn hóa đường dẫn từ xa hay kiểm tra chúng với hệ thống tệp của chính CLI. Đích tự kiểm tra ranh giới hệ thống tệp của nó. Các lệnh bắt đầu cùng nguồn gốc giữ việc kiểm tra và chuẩn hóa thư mục cục bộ, kể cả khi `--executor` được chỉ định rõ.

`resume`, `resume-async`, `fork` và mọi lệnh cuộc trò chuyện hiện có khác giữ nguyên trình thực thi đã lưu của cuộc trò chuyện và từ chối `--executor`. Việc chọn đích không di chuyển cuộc trò chuyện.

## Prompt theo lịch {#scheduled-prompts}

`schedule` quản lý cùng các định nghĩa thuộc bộ điều khiển như **Prompt theo lịch** trong trình duyệt. Nó hoạt động qua HTTP trực tiếp tới bộ điều khiển và các gateway trình thực thi được ủy quyền, không cần quyền quản lý trình thực thi.

```sh
garcon-cli schedule list --json
garcon-cli schedule show <schedule-id> --json
garcon-cli schedule history [schedule-id] --limit 50 --json
garcon-cli schedule create --definition - --json < definition.json
garcon-cli schedule update <schedule-id> --definition - --expected-revision 7 --json < definition.json
garcon-cli schedule disable <schedule-id> --expected-revision 8 --json
garcon-cli schedule enable <schedule-id> --expected-revision 9 --json
garcon-cli schedule delete <schedule-id> --expected-revision 10 --json
```

ID là UUID lịch chạy chính xác, không phải tên hay ID cuộc trò chuyện. Hãy đọc bản sửa đổi của bộ sưu tập từ `list` hoặc `show`; update, enable, disable và delete yêu cầu chỉ định rõ nó. Việc tạo chấp nhận `--expected-revision` tùy chọn và nếu không có thì đọc một mốc cơ sở trước khi gửi một lần. Bản sửa đổi 0 là hợp lệ. Các lần kích hoạt, việc đối chiếu các lần chạy bị lỡ và các chỉnh sửa không liên quan cũng làm tăng bản sửa đổi của bộ sưu tập, nên một xung đột cần đọc mới và một quyết định mới có chủ đích, không phải tự động rebase. Ngay cả một lần đọc cũng có thể đối chiếu các lần chạy bị lỡ.

`--definition` chấp nhận JSON nội tuyến hoặc `-` cho stdin trên máy chủ CLI. Hãy ưu tiên stdin cho văn bản prompt riêng tư. Cả hai đầu vào được giới hạn 256 KiB JSON UTF-8 hợp lệ; yêu cầu thao tác thay đổi được mã hóa giới hạn 512 KiB. Các trường không xác định bị từ chối. Các trường định nghĩa là `name` (tùy chọn), `schedule`, `target` và `prompt`. Không thể cung cấp các trường bản ghi đã lưu như `id`, `enabled`, `nextRunAt` và `createdAt`. Định nghĩa không phải bản chụp: update thay thế một định nghĩa, giữ nguyên ID, thời gian tạo và trạng thái tạm dừng của nó, không thay thế toàn bộ bộ sưu tập.

Một định nghĩa cuộc trò chuyện hiện có (thay ID cuộc trò chuyện mẫu):

```json
{
  "name": "Daily status",
  "schedule": {
    "type": "recurring",
    "firstRunAtUtc": "2099-01-01T09:00:00.000Z",
    "intervalMinutes": 1440,
    "endAtUtc": null
  },
  "target": {
    "type": "existing-chat",
    "chatId": "1000000000000001",
    "busyBehavior": "skip"
  },
  "prompt": "Report the current status."
}
```

Một đích cuộc trò chuyện hiện có dùng trình thực thi của cuộc trò chuyện đó và cwd hiện tại đã được xác nhận, không bao giờ dùng nguồn gốc CLI. `busyBehavior` là bắt buộc: `queue` nhận đầu vào trong hàng đợi thông thường của tiến trình và `skip` bỏ qua một lần chạy khi bận. Nếu phần cuối của hàng đợi nhắm tới một tác nhân, trình thực thi, thư mục hoặc cài đặt thực thi khác, một lần chạy theo lịch sẽ thất bại mà không thay đổi quyền sở hữu. Các đích Literal/Shell ghi lại tác nhân, mốc sở hữu (epoch) và mô hình. Chỉnh sửa cùng cuộc trò chuyện giữ nguyên các thông tin ràng buộc đó; hãy tạo lại có chủ đích sau khi đổi chế độ. Khoảng trắng nguyên văn và văn bản bắt đầu bằng dấu gạch chéo được giữ nguyên, và đầu vào theo lịch không bao giờ gọi các lệnh ứng dụng của ô soạn tin nhắn.

Một cuộc trò chuyện Notes (Shell) mới chạy một lần (thay đường dẫn dự án):

```json
{
  "schedule": { "type": "once", "runAtUtc": "2099-01-01T09:00:00.000Z" },
  "target": {
    "type": "new-chat",
    "executorId": "local",
    "agentId": "shell",
    "projectPath": "/absolute/project/path",
    "model": "notes",
    "apiProviderId": null,
    "modelEndpointId": null,
    "modelProtocol": null,
    "permissionMode": "default",
    "thinkingMode": "none",
    "agentSettingsById": {
      "shell": { "ownerId": "shell", "schemaVersion": 1, "values": {} }
    },
    "tags": [],
    "preambleChoice": { "mode": "defaults" },
    "chatTitleTemplate": "Scheduled note {{current_date}}"
  },
  "prompt": "Synthetic scheduled note"
}
```

Các đích cuộc trò chuyện mới yêu cầu một `executorId` được chỉ định rõ, hoặc `local` hoặc một UUID trình thực thi, ngay cả qua gateway của chính trình thực thi đó. Không có mặc định thực thi nào được suy ra. Hãy khám phá chính xác các giá trị nhà cung cấp/tác nhân/mô hình/cài đặt trước khi tạo các đích khác. `projectPath` phải là tuyệt đối trên máy chủ đích, kể cả khi nhắm tới một trình thực thi khác. Đường dẫn được gửi nguyên vẹn: không có `realpath` cục bộ, mở rộng `~` hay cách hiểu đường dẫn worker ở phía bộ điều khiển. Đích phải sẵn sàng khi tạo hoặc cập nhật một định nghĩa cuộc trò chuyện mới để bộ điều khiển có thể kiểm tra chế độ thực thi, sự tồn tại của dự án và quy tắc chọn tự động. Các lệnh đọc, enable, disable và delete không cần đích sẵn sàng; một nguồn gốc gateway bị ngắt kết nối vẫn không thể truy cập bộ điều khiển và không bao giờ tự động chuyển về Local.

Thời gian phải là chuỗi UTC chuẩn, căn theo phút, kết thúc bằng `:00.000Z`, với lần chạy đầu tiên ít nhất là phút kế tiếp của bộ điều khiển. Khoảng lặp lại là số phút nguyên từ 1 đến 5.256.000 (3.650 ngày); `endAtUtc` bao gồm mốc đó hoặc là null. Các lần cập nhật yêu cầu một lịch tương lai đầy đủ, kể cả cho các tác vụ đã tạm dừng quá hạn. Không chấp nhận ngày tương đối, biểu thức cron hay quy tắc múi giờ. Định nghĩa mới bắt đầu ở trạng thái bật. Việc tạm dừng/xóa ảnh hưởng đến các lần chạy trong tương lai, không ảnh hưởng đến công việc đã được nhận, đang chạy hoặc đang trong hàng đợi. Các lần chạy bị lỡ và việc gửi thất bại không được thử lại. Định nghĩa được lưu bền; đầu vào trong hàng đợi thì không.

Đầu ra JSON là một đối tượng trên stdout, với chẩn đoán trên stderr. List trả về `{revision, prompts}`; show/create/update/enable/disable trả về `{revision, scheduledPrompt}`; delete trả về `{revision, id, deleted:true}`. Đầu ra list dạng người đọc là một bảng; các bản ghi chi tiết dùng JSON ngay cả khi không có `--json`. Các bản ghi cuộc trò chuyện mới được trả về bỏ qua `executorId` cho Local; một định nghĩa thay thế vẫn phải nêu rõ `"executorId":"local"`. History trả về `{revision, retention:"controller-process", capacity:200, runLog}`, mới nhất trước. `--limit` mặc định là 50 và chấp nhận từ 1 đến 200. Nhật ký chỉ giữ 200 kết quả gửi gần nhất trên toàn không gian làm việc, bị xóa khi khởi động lại bộ điều khiển. Nó không phải lịch sử hoàn tất của tác nhân. Việc lọc theo ID lịch chạy đã xóa là hợp lệ; các lần chạy một lần biến mất sau khi kích hoạt hoặc bị lỡ.

Các thao tác thay đổi được gửi một lần. Phản hồi bị mất/sai định dạng/quá lớn hoặc bị gián đoạn sau khi gửi có thể nghĩa là thao tác đã được ghi nhận. Hãy kiểm tra lịch chạy trước khi thử lại; một bản sửa đổi mới không phải khóa khử trùng lặp. Mã thoát là 0 cho thành công đã xác nhận, 2 cho đầu vào CLI không hợp lệ, 3 cho lỗi miền/truyền tải/xung đột hoặc kết quả chưa chắc chắn, và 130 cho gián đoạn.

API hiện có trả về một bản chụp đầy đủ ngay cả cho các thao tác thay đổi. Các danh mục lớn có thể vượt quá giới hạn phản hồi 8 MiB của gateway: việc đọc thất bại và kết quả thao tác thay đổi trở nên chưa chắc chắn. Giới hạn lịch sử phía máy khách không làm giảm payload trên đường truyền. Không cung cấp chạy ngay, sắp xếp lại, tệp đính kèm, mở rộng đoạn mẫu hay lịch sử bền vững. Lệnh `<garcon-schedule>` trong nội dung vẫn là một cách riêng để tạo lịch chạy cho cuộc trò chuyện hiện tại trên cùng bộ lập lịch; việc quản lý CLI không thêm phần bao thao tác vào văn bản prompt. Các lịch chạy quy trình đã xuất bản xuất hiện trong list và history, nhưng chỉ trình duyệt đã xác thực mới có thể xem trước, đăng ký, cập nhật hoặc bật lại sự đồng ý thực thi của chúng. Việc soạn lịch chạy cho một quy trình đã lưu từ hộp thoại Quy trình bị hoãn lại. Lệnh create và update của CLI không thể ghi vào đích quy trình đã xuất bản. Các tuyến chỉ dành cho trình duyệt `POST /api/v1/scheduled-prompts/workflows/update-preview` và `PUT /api/v1/scheduled-prompts/workflows` chuyển một lịch chạy sang bản lưu mới hơn với bản xem trước và phê duyệt mới. Các mục lịch sử lịch chạy quy trình thành công dùng `started-workflow` và `workflowRunId`.

## Ticket {#tickets}

Ticket thuộc về không gian làm việc Garcon đã chọn, độc lập với cuộc trò chuyện và Git. Mọi lệnh dùng API máy chủ đã xác thực; CLI không bao giờ mở cơ sở dữ liệu ticket hay khởi động tác nhân.

```bash
garcon-cli ticket create --title 'Preserve failed-save drafts' --cwd /path/to/worktree
garcon-cli ticket create --title 'Release checklist' --project 'September release' --priority 1
garcon-cli ticket list --ready --json
garcon-cli ticket read G-42
garcon-cli ticket update G-42 --expected-revision 1 --patch '{"status":"in-review","labels":["ui"]}'
garcon-cli ticket claim G-42 --expected-revision 2 --from-chat 1000000000000001
garcon-cli ticket comment G-42 --stdin
garcon-cli ticket history G-42 --limit 20
garcon-cli ticket close G-42 --expected-revision 3 --resolution done --comment 'Verified through the API.'
```

`project` là một chuỗi tùy ý, có thể sửa, không cấp quyền truy cập thư mục. Nếu không chỉ định dự án khi tạo mới, lệnh sẽ tự xác định từ `--cwd` hoặc thư mục tiến trình. Các worktree Git thông thường dùng chung đường dẫn kho chính; các ngữ cảnh không phải Git dùng thư mục chuẩn hóa của chúng. Nếu Git thất bại hoặc không thể nhận diện bản checkout chính, mặc định là `--cwd` hoặc thư mục tiến trình đã được chuẩn hóa. Một `--project` được chỉ định rõ bỏ qua việc tra cứu hệ thống tệp. Danh sách mặc định gồm mọi dự án và các ticket chưa đóng, không phải thư mục tiến trình. Dùng `--include-closed` hoặc `--status closed` được chỉ định rõ để gồm cả công việc đã đóng.

Độ ưu tiên là `0` Khẩn cấp, `1` Cao, `2` Bình thường (mặc định) và `3` Thấp. Create chấp nhận `--label` lặp lại được, `--assignee chat:<id>|user:<ownerKey>|unassigned` và `--parent-id G-n`. Việc gán người dùng bị giới hạn ở khóa chủ sở hữu bất biến của tài khoản đã xác thực hiện tại, ban đầu là tên đăng nhập gốc của nó. Đổi tên đăng nhập không thay đổi bộ chọn. Chủ sở hữu có cấu trúc dùng `{ "kind": "user", "ownerKey": "original-name" }`; tên đăng nhập của người thực hiện thao tác là nhãn được lưu tại thời điểm đó. Update chấp nhận một bản vá JSON chứa title, description, project, trạng thái chưa đóng, priority, labels, assignee hoặc parentId; dùng JSON null để xóa assignee/parent. Chỉ `close` và `reopen` chuyển vào/ra khỏi trạng thái Đã đóng.

Hãy đọc bản sửa đổi hiện tại trước một thao tác thay đổi trường hoặc quy trình. Việc thêm bình luận không cần bản sửa đổi ticket và không làm tăng nó. Claim gán một cách nguyên tử cho bên gọi (hoặc cuộc trò chuyện được khai báo) và chuyển Đang mở sang Đang xử lý; release chỉ gỡ việc gán của bên gọi đó. Cả hai đều không phải khóa kiểm soát truy cập. `--from-chat` ghi lại nguồn gốc được khai báo cùng với danh tính HTTP thực tế; nó không thể cấp quyền sửa một bình luận do cuộc trò chuyện viết.

Các lệnh ticket của tác nhân tạo ra một thông báo ngắn gọn trong bản ghi hội thoại cho mỗi lệnh, với ID ticket có thể nhấp được trong không gian làm việc. Các thông báo quan hệ nêu tên cả hai ticket và loại liên kết; các thông báo danh sách bao gồm các bộ lọc đã cung cấp dưới dạng giá trị nguyên văn. Mỗi thông báo giữ địa chỉ nguồn riêng của nó, kể cả khi một tin nhắn của trợ lý chứa nhiều lệnh. Các gói `garcon-ticket-*-result` gốc mang JSON `{data, context?}` khi thành công hoặc `{errorCode, message, context?}` khi thất bại. Ngữ cảnh tùy chọn chỉ chứa bộ lọc danh sách hoặc loại/đích quan hệ, để việc tải lại lịch sử gốc có thể tạo lại cùng các thông báo mà không sao chép mô tả ticket hay nội dung bình luận.

Các lệnh ticket sai định dạng vẫn hiển thị và không được thực thi. Khi các lệnh ticket của tác nhân được bật, Garcon cũng cố gắng gửi một phản hồi `<garcon-command-rejected>` cho mỗi tin nhắn trợ lý bị ảnh hưởng, chứa các lỗi biên đã phát hiện và hướng dẫn sửa. Với thân JSON, hãy tuần tự hóa JSON trước, rồi thoát XML `&`, `<` và `>` một lần, giữ nguyên các thẻ bên ngoài. Chỉ thử lại các ứng viên bị từ chối: các lệnh hợp lệ khác trong cùng tin nhắn có thể đã được thực thi.

Kết quả ticket và phản hồi từ chối được xếp vào hàng đợi như đầu vào điều khiển ẩn của máy chủ cho một lượt tiếp theo, tôn trọng việc tạm dừng hàng đợi. Chúng không bao giờ định hướng lượt đang hoạt động: một nhà cung cấp có thể xác nhận một lệnh định hướng đến muộn mà không lấy mẫu nó. Cả hai đều không tạo tin nhắn người dùng. Phản hồi đang chờ là tạm thời theo tiến trình và bị mất khi khởi động lại máy chủ; tải lại gốc tạo lại các thông báo mà không phát lại lệnh hay phản hồi.

Các thao tác thay đổi bổ sung:

```bash
garcon-cli ticket release G-42 --expected-revision 4
garcon-cli ticket reopen G-42 --expected-revision 5
garcon-cli ticket comment-edit G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 1 --body 'Updated progress.'
garcon-cli ticket comment-delete G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 2
garcon-cli ticket link G-42 --expected-revision 6 --target-id G-43 --target-revision 1 --link-kind blocks
garcon-cli ticket unlink G-42 --expected-revision 7 --target-id G-43 --target-revision 2 --link-kind blocks
```

`related` là một lựa chọn thay thế không có hướng cho `blocks`. Việc nhóm theo cha không ngụ ý chặn. Các ticket chặn đã hủy vẫn chưa được giải quyết cho đến khi được bỏ liên kết hoặc sau đó được đóng với kết quả “Hoàn thành”. Sửa/xóa bình luận chỉ dành cho tác giả. Việc xóa ẩn nội dung bình luận hiện tại nhưng giữ lại mọi phiên bản trước đó trong lịch sử hoạt động; đó không phải che thông tin.

Việc đọc có giới hạn. Danh sách chấp nhận các bộ lọc truy vấn project, status, priority, một label, assignee, ready và title/description nguyên văn. Giới hạn list/history mặc định là 50, tối đa 100. Hãy theo các phần tiếp nối được trả về với cùng bộ lọc:

```bash
garcon-cli ticket list --before-number 100 --expected-collection-revision 12
garcon-cli ticket read G-42 --include-description false --comment-limit 10 --before-comment-sequence 21 --expected-collection-revision 12
garcon-cli ticket history G-42 --before-sequence 300 --limit 20
```

Các phần tiếp nối list/comment yêu cầu bản sửa đổi bộ sưu tập được trả về; hãy làm mới từ trang đầu tiên nếu nó đã thay đổi. Lịch sử hoạt động bất biến không cần kiểm tra mã bản sửa đổi. `--include-description false --comment-limit 0` chỉ đọc siêu dữ liệu và liên kết. Phản hồi không bao giờ âm thầm cắt ngắn nội dung do tác giả viết.

Mọi thao tác thay đổi in ID yêu cầu được tạo, ID kho mong đợi và tiền tố lệnh thử lại đã phân giải của nó ra stderr **trước** khi gửi. Các lệnh tạo cũng in dự án đã phân giải. Nếu mất xác nhận, hãy dùng tiền tố kết nối đó với cùng thao tác và thân ticket, thay thế hoặc thêm `--request-id`, `--expected-store-id` đã in và `--project` được suy ra cho lệnh tạo. Tiền tố bao gồm thư mục gốc cấu hình và vai trò runtime đã chọn, không bao giờ là `auto`. Hãy thay các tùy chọn kết nối cũ thay vì thêm bản trùng lặp. Thử lại qua Local thay vì trình thực thi gốc là một thẩm quyền khác và không khử trùng lặp. Máy chủ trả về kết quả đã ghi nhận ban đầu, ngay cả sau các chỉnh sửa sau đó hoặc khởi động lại. Kết quả đó xác nhận thao tác; hãy dùng `read` để lấy trạng thái hiện tại. Một payload đã thay đổi dưới cùng danh tính sẽ xung đột. Một cơ sở dữ liệu ticket thay thế có ID kho khác và từ chối các yêu cầu cũ. CLI không bao giờ tự động gửi lại các thao tác thay đổi hay lưu stdin để phục hồi.

`--stdin` cung cấp mô tả cho lệnh tạo, nội dung bình luận hoặc bình luận đóng dưới dạng UTF-8 chặt chẽ tối đa 48 KiB; nó loại trừ lẫn nhau với cờ nội tuyến tương ứng. Các yêu cầu được mã hóa phải vừa 64 KiB, nên văn bản nhiều ký tự thoát có thể cần thân nhỏ hơn. `--json` chỉ phát ra phản hồi có kiểu trên stdout; gợi ý tiến độ/thử lại ở lại stderr. Đầu ra cho người đọc hiển thị các chuỗi điều khiển terminal một cách nhìn thấy được; JSON vẫn không mất mát trong khi thoát các điều khiển terminal. Mã thoát 0 nghĩa là thành công đã xác nhận, 2 nghĩa là đầu vào CLI không hợp lệ và 3 nghĩa là lỗi miền/truyền tải. Một lệnh bị gián đoạn thoát với mã 130 và có thể đã được ghi nhận.

## Trình duyệt {#browser}

`garcon-cli browser` điều khiển các tab trình duyệt thuộc trình thực thi được mô tả trong [Tab trình duyệt trên trình thực thi](./executor/browser.md). Đây là cách tác nhân dùng trình duyệt: mọi nhà cung cấp có công cụ shell đều có thể gọi nó và đọc kết quả trong lượt của mình. Mọi lệnh hoạt động qua HTTP trực tiếp tới bộ điều khiển và một gateway trình thực thi được ủy quyền với quyền truy cập CLI thông thường của không gian làm việc.

```bash
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser tabs
garcon-cli browser snapshot <tab-id>
garcon-cli browser click <tab-id> e12
garcon-cli browser type <tab-id> e7 'synthetic@example.com' --submit
garcon-cli browser wait <tab-id> --text 'Signed in' --timeout-ms 15000
garcon-cli browser screenshot <tab-id> --output page.png
garcon-cli browser release <tab-id>
```

| Lệnh | Tác dụng |
| --- | --- |
| `tabs` | Liệt kê ID tab, người giữ và mọi ID hộp thoại hiển thị. |
| `open [<url>]` | Mở một tab do tác nhân giữ và in ID tab của nó. Máy chủ không có scheme dùng `http` cho loopback, địa chỉ IP và cổng được chỉ định rõ, nếu không thì dùng `https`. |
| `close <tab-id>` | Đóng một tab; đóng một tab đã không còn cũng thành công. |
| `navigate <tab-id> <url>`, `back`, `forward`, `reload` | Điều hướng tab. |
| `snapshot <tab-id>` | In cây trợ năng dưới dạng các dòng thụt lề như `- button "Sign in" [ref=e12]`. |
| `click <tab-id> <ref> [--button left\|middle\|right] [--double]` | Nhấp vào giữa phần tử. |
| `hover <tab-id> <ref>` | Di chuyển con trỏ qua phần tử. |
| `type <tab-id> <ref> <text\|-> [--submit]` | Thay thế giá trị của trường; `--submit` nhấn Enter sau đó. |
| `press <tab-id> <key>` | Nhấn một phím như `Enter`, `Tab` hoặc `Control+A`. |
| `select <tab-id> <ref> <value>...` | Chọn các tùy chọn theo giá trị hoặc nhãn hiển thị. Một ô chọn đơn nhận đúng một giá trị. |
| `scroll <tab-id> [--ref <ref>] [--dx <px>] [--dy <px>]` | Chỉ một tham chiếu sẽ đưa phần tử vào tầm nhìn. Các delta cuộn tại phần tử hoặc giữa khung nhìn và trở về khi cuộn xong. |
| `upload <tab-id> <ref> <path>...` | Đặt tối đa 32 tệp vào một ô nhập tệp. |
| `evaluate <tab-id> <expression\|->` | Đánh giá JavaScript trong trang và in kết quả JSON. `undefined` được in là `undefined` và có `valueJson` null với `--json`; hàm, ký hiệu và `NaN` được in dưới dạng chuỗi JSON mô tả của chúng. |
| `wait <tab-id> [--text <text>] [--url <fragment>] [--timeout-ms <ms>]` | Chờ văn bản trang hoặc một đoạn URL, thăm dò mỗi 250 ms trong khoảng từ 1 đến 30.000 ms (mặc định 10.000). |
| `screenshot <tab-id> --output <file.png> [--force]` | Ghi một tệp PNG của khung nhìn, bất kể phần mở rộng của tệp. |
| `dialog <tab-id> accept\|dismiss --dialog-id <id> [--text <prompt-text>]` | Trả lời hộp thoại JavaScript đang mở của tab. `accept` không có `--text` gửi văn bản mặc định của prompt; `--text` chỉ áp dụng cho hộp thoại `prompt()`. |
| `release <tab-id>` | Xóa quyền giữ của tác nhân để một người hoặc tác nhân khác có thể dùng tab. |

Mọi lệnh chấp nhận `--executor local|<uuid>`. Nếu không có nó, các lệnh dùng trình thực thi mặc định của ngữ cảnh CLI: Local qua bộ điều khiển, hoặc trình thực thi gốc qua gateway của nó, không bao giờ tự động chuyển về Local. Tab và ID của chúng thuộc về trình thực thi đó; một tab trên trình thực thi khác cần cùng `--executor` được chỉ định rõ trên mọi lệnh.

CLI luôn hành xử như một tác nhân, kể cả khi một người chạy nó trong terminal. Bộ điều khiển gắn chính sách trang web của tác nhân được cấu hình trong cài đặt Garcon, và trình thực thi thực thi nó theo nguồn gốc hiện tại của trang trước khi điều hướng và mọi thao tác. Tác nhân chỉ có thể mở URL `http`, `https` và `about:blank`, và chính sách quyết định quyền truy cập, tải xuống và tải lên theo từng trang web; theo mặc định nó cho phép truy cập và tải xuống và từ chối tải lên. Chính sách không thể truy cập được qua CLI.

Một tab được giữ bởi một người, một tác nhân hoặc không ai. Các tab mà tác nhân mở bắt đầu được tác nhân giữ. Trong khi một người giữ tab, các thao tác của tác nhân thất bại với `BROWSER_USER_IN_CONTROL`; hãy mở tab khác hoặc nhờ người đó để tác nhân tiếp tục. `release` trả tab lại. Các tab do tác nhân giữ mà không ai xem sẽ đóng sau 30 phút không có yêu cầu từ tác nhân.

Các ref lấy từ kết quả lệnh snapshot mới nhất của tab. Chạy lại lệnh snapshot hoặc điều hướng khung chính sẽ xóa các ref cũ, và một ref đã bị xóa thất bại với `BROWSER_STALE_REF`: hãy chạy lại lệnh snapshot và dùng các ref mới. Kết quả lệnh snapshot bị giới hạn ở 20.000 ký tự và kết quả đánh giá ở 64 KiB; việc cắt ngắn được báo cáo trên stderr. Trong khi một hộp thoại JavaScript đang mở, các thao tác trang thất bại cho đến khi `dialog` trả lời nó. Không lệnh nào chờ một hộp thoại xuất hiện; hãy thăm dò `tabs --json` và đọc `dialogId` của tab. Truyền đúng giá trị đó cho `dialog --dialog-id`; một ID từ hộp thoại trước không thể trả lời một hộp thoại thay thế. ID null nghĩa là không có hộp thoại nào hiển thị với tác nhân. Bộ điều khiển ẩn nó khi một người giữ tab hoặc trình thực thi không thể xác nhận quyền truy cập vào cả tài liệu hiện tại lẫn nguồn gốc của hộp thoại. Một trang `about:blank` được phép vẫn có thể có ID hiển thị.

Một trình thực thi giữ tối đa tám tab trình duyệt, và cửa sổ bật lên cũng tính vào giới hạn đó. Một cửa sổ bật lên mà trang mở vượt quá giới hạn sẽ bị đóng ngay, mặc dù `window.open` của trang vẫn trả về một đối tượng cửa sổ; hãy đóng một tab và lặp lại thao tác nếu thiếu một cửa sổ bật lên.

Bộ điều khiển giới hạn mọi bản ghi tab CLI, kể cả `release`, chỉ gồm `tabId`, `holder` và `dialogId`. Nó bỏ qua URL, tiêu đề, nội dung hộp thoại và tải xuống bất kể quyền truy cập trang web. Đầu ra thông thường hiển thị các ID đó và người giữ; `snapshot` và `evaluate` thêm kết quả của chúng. `--json` in phản hồi có kiểu của bộ điều khiển. JSON ảnh chụp màn hình báo cáo đường dẫn đã ghi, kích thước và số byte thay vì hình ảnh. Ghi delta cuộn âm là `--dy=-600`.

`type -` và `evaluate -` đọc tối đa 64 KiB UTF-8 từ stdin nơi CLI chạy; một dấu kết thúc dòng ở cuối bị loại khỏi văn bản được gõ. Đường dẫn tải lên nêu tên tệp trên trình thực thi của tab. Khi tab nằm trên trình thực thi của chính CLI, đường dẫn tương đối được phân giải theo thư mục hiện tại; với trình thực thi khác chúng phải là tuyệt đối và được gửi nguyên vẹn. `screenshot --output` ghi một tệp PNG riêng tư nơi CLI chạy, một cách nguyên tử, từ chối đường dẫn đã tồn tại trừ khi có `--force`, và luôn từ chối một thư mục. Việc ghi thất bại báo cáo lý do của hệ điều hành, như thiếu thư mục cha.

Các thao tác được gửi một lần và không bao giờ được thử lại tự động. Hết thời hạn, mất phản hồi, gián đoạn hoặc lỗi máy chủ sau khi gửi có thể nghĩa là thao tác đã chạy; CLI nói rõ điều đó và để tab nguyên như cũ. `BROWSER_ACTION_PARTIAL` (HTTP 422) cũng nghĩa là trang có thể đã thay đổi, ví dụ nếu việc gõ thành công nhưng gửi đi thất bại. Hãy kiểm tra tab bằng `snapshot` trước khi thử lại. Các lần từ chối đã xác nhận, như ref cũ hoặc một người đang điều khiển, giữ nguyên lỗi ban đầu của chúng. Mã thoát theo bảng trong [Truyền nhận bất đồng bộ và định hướng](#asynchronous-delivery-and-steering): `2` cho đầu vào không hợp lệ, `3` cho lỗi trình duyệt, truyền tải và kết quả chưa chắc chắn, và `130` cho gián đoạn.

## Bắt đầu và tiếp tục {#start-and-resume}

Siêu dữ liệu cho người đọc, hiển thị bản ghi hội thoại và chẩn đoán hiển thị các ký tự điều khiển terminal một cách nhìn thấy được. JSON và tài liệu đã xuất vẫn không mất mát. Phản hồi cuối của trợ lý thoát các ký tự điều khiển khi stdout là terminal; phản hồi cuối qua đường ống giữ nguyên văn bản gốc.

Bắt đầu một cuộc trò chuyện hiển thị và chờ lượt đã được tiếp nhận của nó:

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  --permissions acceptEdits \
  --reasoning-effort high \
  --title "Implement validation" \
  --tag implement \
  "Implement the validation and run its focused tests."
```

Ở dạng văn bản thường, start và resume in mã định danh đã được tiếp nhận trước khi chờ.

```text
chat id: 1785337200123456
turn id: 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

Tiếp tục cùng phiên tác nhân mà không lặp lại lựa chọn đã lưu của nó:

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  "Address the review findings."
```

Bắt đầu một cuộc trò chuyện mà không chờ lượt của nó kết thúc:

```bash
garcon-cli --runtime controller start-async \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  "Investigate the failing release check."
```

`start-async` in ID cuộc trò chuyện và lượt đã được tiếp nhận, rồi trở về. `--json` phát ra một gói JSON có phiên bản chứa chính xác biên nhận, cuộc trò chuyện mẹ, quan hệ nguồn gốc, instance máy chủ, không gian làm việc và kết quả cập nhật tiêu đề. Hãy dùng ID lượt với `wait` khi cần xác định chính xác lượt nào đã kết thúc.

`start --json` và `resume --json` đồng bộ đệm một tài liệu có phiên bản cho đến khi lượt kết thúc. Chúng dùng lại các trường tiếp nhận bất đồng bộ tương ứng và thêm `turnReceipt`; `resume` cũng báo cáo kết quả cập nhật tiêu đề của nó. Các biên nhận thất bại, bị gián đoạn và không có đầu ra vẫn được in trước khi CLI trả về cùng mã thoát khác 0 như đầu ra thông thường.

Nếu việc thăm dò trạng thái thất bại sau khi tiếp nhận trên cùng bộ điều khiển, `start`, `resume` và `fork` có kèm prompt đồng bộ báo cáo `chatId` và `turnId` đã được tiếp nhận trên stderr. Stdout JSON vẫn trống. Gián đoạn và khởi động lại bộ điều khiển có chẩn đoán riêng. Việc thực thi có thể tiếp diễn. Hãy kiểm tra đúng lượt đó trong Garcon hoặc dùng `wait <chat-id> --turn <turn-id> --json` với quyền truy cập biên nhận trước khi gửi lại.

Để có mã định danh ngay lập tức, hãy dùng `start-async --json` hoặc `resume-async --json` rồi `wait --json`. Hãy kiểm tra [quy tắc quyền khi tiếp tục](#asynchronous-delivery-and-steering) trước. Khi chuyển sang tiếp tục bất đồng bộ, lệnh có thể kế thừa và áp dụng chế độ bỏ qua kiểm tra quyền đã lưu của cuộc trò chuyện.

Các cuộc trò chuyện mới được tạo qua CLI nhận thẻ `cli`. Thêm thẻ lặp lại được bằng `--tag review --tag delegated`. `--title` đặt tiêu đề cuộc trò chuyện.

Các lần ghi tiêu đề cuộc trò chuyện mới bị giới hạn 4 KiB UTF-8 sau khi cắt khoảng trắng, kể cả đổi tên và `--title`. Các tiêu đề đã lưu quá lớn hiện có được giữ nguyên cho đến khi có một lần đổi tên chủ động nằm trong giới hạn; chúng vẫn có thể gây ra các lần đọc gateway quá lớn cho đến khi được sửa. Tiêu đề dẫn xuất từ fork dành chỗ cho hậu tố số của chúng. Tiêu đề được tạo giữ giới hạn chặt hơn 120 ký tự của chúng.

Dùng `--parent <chat-id>` khi cuộc trò chuyện mới được ủy quyền từ một cuộc trò chuyện hiện có, ví dụ khi một tác nhân khởi động tác nhân khác để đánh giá. Garcon ghi cuộc trò chuyện mẹ trong `parentChatId` và hiển thị cuộc trò chuyện con bên dưới cuộc trò chuyện mẹ trong thanh bên. Cuộc trò chuyện mẹ phải tồn tại trong cùng không gian làm việc. Việc khai báo nó không sao chép nội dung bản ghi hội thoại, không kế thừa cài đặt thực thi và không làm cho cuộc trò chuyện nào chờ cuộc trò chuyện kia. `--parent` chỉ dùng khi tạo và không thể dùng với `resume`. Dùng `set-parent` để sửa việc ủy quyền sau đó.

`garcon-cli list prompts` và `garcon-cli list scripts` đánh dấu một mục là `unavailable` khi bộ điều khiển báo lỗi văn bản hoặc script. Danh sách không kèm văn bản và mã nguồn Python, kể cả khi dùng `--json`. Hãy sửa tệp hoặc lưu một bản thay thế trước khi chọn nó trong một cuộc trò chuyện mới.

Với `start` và `start-async`, bỏ qua cả `--preamble` và `--no-preamble` để máy chủ tự chọn các mục theo dự án, tác nhân và thẻ của chat mới. Chat được ủy quyền không kế thừa thẻ hay lựa chọn của chat mẹ.

Dùng `--no-preamble` cho một lựa chọn rỗng được chỉ định rõ. Thay vào đó, hãy lặp lại `--preamble <alias|uuid>` cho văn bản hoặc nhóm script mặc định, hoặc `--preamble <alias|uuid>:<group>` cho một nhóm script có tên. Ví dụ, `--preamble 11111111-1111-4111-8111-111111111111:member` chọn nhóm `member` của tệp đã cài. Thứ tự quan trọng. Chỉ chọn mỗi mục một lần bằng bí danh hoặc UUID v4 viết thường. Tên nhóm khớp `[a-z][a-z0-9_]{0,63}`. Hãy bỏ hậu tố cho nhóm mặc định vì `:default` không hợp lệ. Resume giữ lựa chọn hiện có của cuộc trò chuyện.

`garcon-cli show <alias|uuid>` hiển thị prompt hoặc script đã lưu. Với prompt, dùng `--expand` để dùng đối số mặc định hoặc `--arguments <text>` để nhập đối số riêng. Cung cấp ngữ cảnh bằng `--chat <id>` hoặc `--cwd <path>`. Script không hỗ trợ các tùy chọn này.

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --parent 1785337200123456 \
  --agent claude \
  --model claude-sonnet-4-5 \
  --tag review \
  "Review the parent chat's implementation."
```

CLI hỗ trợ ủy quyền có khả năng ghi và không ép chế độ lập kế hoạch. Các giá trị quyền và suy luận dùng danh mục hiện tại của tác nhân đã chọn. Một prompt `-` duy nhất đọc stdin UTF-8. Dùng `--` trước văn bản prompt bắt đầu bằng một token giống tùy chọn. Prompt bắt đầu bằng từ lệnh là không mơ hồ sau `start`, `start-async` hoặc `resume`.

Với các tác vụ dài, hãy chọn **Bền bỉ** trong menu mức suy luận của Codex hoặc dùng `--agent codex --model gpt-6.3-astra --reasoning-effort persistent`. Điều này cho Codex nhiều thời gian hơn cho một lượt và có thể dùng nhiều token hơn. Nó không lên lịch các lượt mới hay khởi động lại công việc bị gián đoạn. Hãy chọn **Mặc định** (`--reasoning-effort none`) hoặc mức khác trước khi chuyển một cuộc trò chuyện hiện có sang mô hình khác.

Với `start`, `start-async` và `resume` bàn giao cho một tác nhân khác, việc bỏ qua `--reasoning-effort` giữ mức suy luận đã lưu nếu nó tương thích với mô hình đã chọn. Mức Bền bỉ đã lưu quay về `none` trên các mô hình khác GPT-6.3-Astra. Một mức không tương thích được yêu cầu rõ ràng sẽ bị từ chối, không bị thay thế.

Việc ngắt terminal tách CLI ra mà không dừng công việc trong Garcon.

## Fork cuộc trò chuyện {#fork-chats}

Tạo một fork toàn cuộc trò chuyện tại mốc bản ghi hội thoại hiện tại của cuộc trò chuyện nguồn:

```bash
garcon-cli --runtime controller fork 1785337200123456
```

Thêm một prompt để tạo fork và bắt đầu lượt đầu tiên của nó một cách nguyên tử. Đây là một thao tác máy chủ, không phải một fork rồi đến một lệnh resume được tiếp nhận riêng:

```bash
garcon-cli --runtime controller fork 1785337200123456 \
  "Continue the investigation in a separate chat."

garcon-cli --runtime controller fork-async 1785337200123456 \
  --json "Run the independent review."
```

`fork` không kèm prompt trở về sau khi tạo. `fork` có prompt chờ lượt mới, trong khi `fork-async` trả về ngay danh tính fork và lượt đã được tiếp nhận của nó. Một tin nhắn `-` duy nhất đọc stdin. Mọi dạng đều chấp nhận `--json`; JSON có prompt đồng bộ thêm `turnReceipt` vào cùng các trường tiếp nhận do `fork-async` phát ra.

Fork thất bại an toàn (fail closed) khi nhà cung cấp không thể tạo một fork gốc hoàn chỉnh. Chỉ truyền `--allow-handoff-fork` khi một fork từ sổ bản ghi Garcon đóng băng là phương án dự phòng chấp nhận được. Phương án dự phòng giữ bản ghi hội thoại trung lập với nhà cung cấp nhưng bắt đầu một phiên gốc mới. Fork tại tin nhắn không được cung cấp qua lệnh CLI này.

`fork` và `fork-async` có prompt kế thừa cài đặt thực thi đã lưu của cuộc trò chuyện nguồn, kể cả chế độ quyền của nó, trên cả runtime của bộ điều khiển và trình thực thi. `--allow-handoff-fork` chỉ cho phép phương án dự phòng dùng lịch sử.

Các fork có prompt dùng sổ bản ghi lệnh và thử lại an toàn một yêu cầu tương quan giống hệt sau lỗi truyền tải chưa rõ. Các fork không kèm prompt được gửi không kèm danh tính yêu cầu, nên chúng không được thử lại tự động; một lỗi chưa rõ nêu ID cuộc trò chuyện đích được tạo để kiểm tra trước.

## Khám phá chính xác các lựa chọn {#discover-exact-selections}

Với [cuộc trò chuyện lệnh Shell](./shell.md), `list models --agent shell` liệt kê các biến thể thực thi shell và `--model sh|bash|zsh|fish` chọn một biến thể. Không cần chọn nhà cung cấp, endpoint, quyền hay mức suy luận. Các lệnh start và resume giữ nguyên mã lệnh và trả về stdout dưới dạng dữ liệu thuần. Nếu lệnh thành công mà không in gì, kết quả là chuỗi rỗng.

Các mục danh mục tác nhân và `list agents --json` luôn bao gồm `executionPolicy` (`conversation` hoặc `literal`) và `selectionLabel`. `list models --json` cũng bao gồm nhãn đó; danh sách thông thường dùng nó làm tiêu đề cột lựa chọn. Siêu dữ liệu thực thi không đầy đủ bị từ chối thay vì được coi là hội thoại.

Hãy truy vấn máy chủ đang chạy thay vì đoán giá trị nhà cung cấp, mô hình, quyền hoặc mức suy luận:

```bash
garcon-cli list agents
garcon-cli list providers --agent codex
garcon-cli list endpoints --provider local-openai --agent codex
garcon-cli list models --agent codex --provider local-openai
garcon-cli list permissions --agent codex
garcon-cli list reasoning-efforts --agent codex
```

Các lệnh list in bảng gọn và chấp nhận `--json` cho script và tác nhân.

`--provider` chấp nhận ID nhà cung cấp đã cấu hình hoặc tên hiển thị chính xác, phân biệt chữ hoa/thường của nó. Đặt trong dấu ngoặc kép các tên có dấu cách. ID được ưu tiên hơn tên. Nếu nhiều nhà cung cấp có cùng tên, hãy dùng ID; các bộ lọc tác nhân, mô hình và endpoint không phân biệt được tên nhà cung cấp. Điều này áp dụng cho danh sách danh mục, lệnh bắt đầu và ghi đè mô hình khi tiếp tục. Việc định tuyến đã phân giải và cấu hình cuộc trò chuyện đã lưu luôn dùng ID chuẩn. Đổi tên nhà cung cấp thay đổi tên mà các lệnh trong tương lai có thể chọn, mà không thay đổi các cuộc trò chuyện hiện có.

## Tra cứu theo phiên gốc {#lookup-by-native-session}

Phân giải ràng buộc phiên gốc hiện tại của một tác nhân qua máy chủ đã xác thực:

```bash
garcon-cli lookup-native-session session-123
garcon-cli lookup-native-session session-123 --agent codex
```

Lookup tìm trong các ràng buộc hiện tại trên trình thực thi đã chọn. Bộ lọc `--agent` tùy chọn dùng một ID tác nhân chính xác. Nếu bộ điều khiển biết các tác nhân đã cài của trình thực thi đó, một ID ngoài danh sách đó bị từ chối là không được hỗ trợ. Nếu không có danh sách, bộ lọc vẫn áp dụng cho các ràng buộc đã lưu. Trình thực thi không cần trực tuyến. Đúng một kết quả khớp chỉ in ID cuộc trò chuyện Garcon gồm 16 chữ số và một dòng mới. Không có kết quả khớp hoặc nhiều kết quả khớp sẽ thất bại mà không ghi ra stdout. Các ràng buộc lịch sử, đã thay thế, đã bàn giao, đã xóa nội dung và đã xóa không được tìm.

## Trình bày tin nhắn {#message-presentation}

Các tin nhắn start, resume và `resume-async` có thể thêm một phần đầu trực quan bằng `--message-title` và `--message-style info|notice|error|custom`. Chỉ riêng tiêu đề sẽ dùng `notice`. Kiểu tùy chỉnh dùng `--color <light[,dark]>`.

Trình bày phân biệt tin nhắn người dùng thông thường trong Garcon và không được đưa vào prompt gửi cho tác nhân. `--collapsible` bắt đầu với thân tin nhắn được thu gọn.

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  --message-title "Deployment constraint" \
  --color 0ea5e9,7dd3fc \
  --collapsible \
  "Do not deploy until the migration checksum matches."
```

Khởi động lại, phát lại, chia sẻ và fork đóng băng giữ nguyên cách trình bày của CLI. Thao tác chủ động Tải lại lịch sử gốc và các đoạn fork gốc của nhà cung cấp có thể làm mất nó.

## Tìm kiếm và lịch sử trò chuyện {#search-and-chat-history}

Liệt kê một trang có giới hạn siêu dữ liệu cuộc trò chuyện, tùy chọn dùng các toán tử bộ lọc cuộc trò chuyện của thanh bên. Bộ điều khiển lọc và phân trang danh mục. Sau khi khám phá endpoint, mỗi lệnh `chats`, `search` hoặc `read` phát một yêu cầu có kiểu trên một trong hai listener CLI. Máy khách không tải trước danh mục cuộc trò chuyện hay phân trang qua bản ghi hội thoại.

Tóm tắt cuộc trò chuyện và tìm kiếm bao gồm trường `executorId` ghi rõ trình thực thi (`local` cho các ràng buộc Local cũ). Danh sách cho người đọc, kết quả tìm kiếm và status hiển thị trình thực thi tách biệt với đường dẫn dự án, vì các đường dẫn giống hệt nhau có thể chỉ các máy chủ khác nhau.

```bash
garcon-cli --runtime controller chats --json
garcon-cli --runtime controller chats \
  --filter 'project:/garcon tag:cli is:!archived' \
  --limit 50 --offset 0
```

Các toán tử siêu dữ liệu được hỗ trợ là `title:`, `tag:`, `agent:`, `model:`, `project:`, `id:` chính xác, `parent:` ủy quyền trực tiếp, `source:` quan hệ nguồn gốc trực tiếp, `created-before:`, `created-after:`, `updated-before:`, `updated-after:`, `status:active|unread` và `is:pinned|normal|archived`. Phủ định một nhóm thứ tự bằng `is:!pinned`, `is:!normal` hoặc `is:!archived`. Các giá trị danh tính phân tách bằng dấu sổ đứng là các lựa chọn thay thế OR trong một mệnh đề và các mệnh đề danh tính lặp lại được AND. Các nhóm title và tag lặp lại cũng được AND; các giá trị agent, model và project tích lũy thành các lựa chọn thay thế. Các từ khóa không kèm toán tử được AND và khớp tiêu đề cuộc trò chuyện, đường dẫn dự án và thẻ; các bản xem trước đầu và cuối chỉ được tính khi bên gọi cũng có quyền truy cập bản ghi hội thoại. Nếu không có quyền truy cập đó, phép chiếu siêu dữ liệu cũng bỏ qua các tiêu đề dẫn xuất từ tin nhắn đầu tiên. `chats` sắp xếp theo hoạt động hiệu lực giảm dần và dùng ID cuộc trò chuyện làm yếu tố phá hòa ổn định. Toán tử `workflow:` của thanh bên lọc các lần chạy quy trình trong trình duyệt, và `chats --filter` đọc nó như một từ khóa không kèm toán tử.

`parent:<chat-id>` liệt kê các cuộc trò chuyện con được ủy quyền trực tiếp; `source:<chat-id>` liệt kê các fork và phần tiếp nối bàn giao được tạo từ nguồn đó. Không cái nào đi theo tổ tiên. Một cuộc trò chuyện có thể khớp cả hai với các ID khác nhau. Tóm tắt JSON hiển thị `parentChatId` và `lineage` bất biến một cách độc lập, không hiển thị `parentRelation`.

Giá trị bộ lọc chỉ có ngày nghĩa là `00:00:00.000Z`. Ngày giờ phải theo RFC3339 với `Z` được chỉ định rõ hoặc độ lệch số và độ chính xác tối đa đến mili giây. Các phép so sánh trước và sau là nghiêm ngặt. `created-*` dùng thời gian tạo cuộc trò chuyện; `updated-*` dùng hoạt động bản ghi hội thoại/danh sách gần nhất. Các thay đổi đổi tên, gắn thẻ, ghim và lưu trữ không làm tăng trường hoạt động đó.

Tìm nội dung bản ghi hội thoại đã chuẩn hóa và nối từng kết quả khớp với siêu dữ liệu cuộc trò chuyện:

```bash
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search rebuild --json
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' \
  --filter 'project:/garcon agent:codex' \
  --sort relevance --limit 20 --offset 0 --snippets 20 --role user --json
```

`--snippets` chấp nhận 1–20 kết quả cho mỗi cuộc trò chuyện (mặc định 3). `--role` chọn `user`, `assistant`, `tool` hoặc `system` trước khi lấy mẫu các tin nhắn khớp. Các cơ sở dữ liệu tìm kiếm mới bao gồm chỉ mục tác giả bao phủ ngay từ khi tạo. Một cơ sở dữ liệu hiện có không có nó vẫn mở bình thường và việc lọc theo tác giả dùng phương án dự phòng khớp riêng lẻ cho đến khi chỉ mục dẫn xuất được dựng lại; không có việc dựng nền nào làm chậm các lần ghi mới. Phương án dự phòng báo cáo resultsTruncated sau 12.000 ứng viên cho mỗi thuật ngữ. Các phiên bản cũ yêu cầu lược đồ trước đó sẽ tự động bỏ cơ sở dữ liệu tìm kiếm dẫn xuất và lập chỉ mục lại bản ghi hội thoại khi hạ cấp.

Tìm kiếm bản ghi hội thoại bị tắt theo mặc định và được bật hoặc tắt có chủ đích bằng `transcript-search enable|disable`. Khi tìm kiếm được bật, `transcript-search rebuild` xóa và tạo lại chỉ mục dẫn xuất, rồi bắt đầu một lần đồng bộ lại hoàn toàn. `transcript-search status` báo cáo pha lập chỉ mục, phạm vi cuộc trò chuyện, công việc lập chỉ mục đang xếp hàng và đang hoạt động, tiến độ tồn đọng và đồng bộ lại, mã lỗi cuối cùng, và thống kê độ trễ tiếp nhận/thực thi/tổng của truy vấn. Trạng thái JSON là tài liệu trạng thái máy chủ đã được kiểm tra hợp lệ.

Tìm kiếm theo từ vựng đối với các từ thông thường. Cụm từ đặt trong ngoặc kép yêu cầu các từ liền kề trong một mục đã lập chỉ mục. Các thuật ngữ chứa dấu câu, như `#731`, `ABC-123`, `file_name` hoặc `/workspace/src/index.ts`, thay vào đó khớp cách viết nguyên văn của chúng, không phân biệt chữ hoa/thường, giữ nguyên dấu câu và không mở rộng tiền tố từ. Các biên từ định danh là chính xác: `#731` không khớp `731` hay `#7310`. Đặt định danh trong ngoặc kép giữ nguyên hành vi nguyên văn đó; cụm từ trong ngoặc kép có dấu câu cũng giữ dấu câu đó. Khoảng trắng được chuẩn hóa thành dấu cách. Dấu câu văn xuôi cũng có ý nghĩa: `TypeError:` yêu cầu dấu hai chấm, và dấu nháy đơn thẳng với dấu nháy đơn cong là khác nhau. Cách viết nguyên văn không gộp dấu hay dạng Unicode tổ hợp/tách rời. Việc khớp không phân biệt chữ hoa/thường giữ các giới hạn bộ tách từ Unicode và gộp chữ hoa/thường hiện có của chỉ mục; một số cặp chữ hoa/thường Unicode mới hơn không tương đương trong chỉ mục. Bộ tách từ của nó cũng coi một số ký hiệu mới hơn và ký tự sử dụng riêng tư là ký tự từ. Một định danh đứng ngay trước một trong các ký tự đó có thể không được tìm thấy khi đứng riêng, ngay cả khi ký tự đó trông giống dấu câu hoặc emoji. Các truy vấn nguyên văn giữ các ứng viên FTS chính xác thay vì các ứng viên tiền tố rộng. Không có cú pháp ký tự đại diện: `*` là dấu câu nguyên văn. Các kết quả khớp tiền tố được hiển thị là `prefix("word")`, không phải cú pháp truy vấn. Dùng dấu nháy kép cho cụm từ chứa dấu nháy đơn; dấu nháy đơn phân cách cụm từ và không thể chứa dấu nháy đơn. Khoảng trắng ngoài ngoặc kép phân tách các thuật ngữ, kể cả khoảng trắng Unicode. Một dấu nháy mở ngay sau `:` nằm trong cùng thuật ngữ, như trong `key:"value"`. Các dấu nháy kép khác bắt đầu một cụm từ riêng, và một dấu nháy đóng kết thúc thuật ngữ của nó: `class="banner"` và `"type":"tool_use"` do đó biên dịch thành các thuật ngữ riêng. Hãy đặt cả một mảnh trong dấu nháy đơn, như `'class="banner"'` hoặc `'"type":"tool_use"'`, để yêu cầu cách viết nguyên văn của nó trong một mục. Các thuật ngữ được AND ở phạm vi cuộc trò chuyện và có thể xuất hiện trong các tin nhắn khác nhau; các từ thông thường không đặt trong ngoặc kép có ít nhất ba điểm mã dùng khớp tiền tố. Kết quả thông thường hiển thị truy vấn đã được diễn giải, gắn nhãn hoạt động cuộc trò chuyện tách biệt với dấu thời gian của đoạn trích, và in một lệnh `read` tiếp theo chính xác mang không gian làm việc đã phân giải, thư mục cấu hình, khẳng định máy chủ tùy chọn và mọi danh mục include cần thiết để giữ lại mốc khớp. Dấu thời gian của đoạn trích trả lời khi nào tin nhắn khớp được viết; việc sắp xếp theo hoạt động không sắp xếp các lần nhắc theo thời gian.

Việc lọc siêu dữ liệu diễn ra trước khi xếp hạng và giới hạn tập ứng viên của máy chủ. Một bộ lọc rỗng tìm trong mọi ứng viên được phép. Một bộ lọc chọn hơn 10.000 cuộc trò chuyện bị từ chối thay vì được chia thành các lần tìm kiếm xếp hạng độc lập.

Kết quả tìm kiếm được phân trang. Chỉ theo `page.hasMore` và `page.nextOffset`; một mảng kết quả ngắn không chứng minh việc phân trang đã hoàn tất. Các trang theo độ lệch không phải bản chụp trong khi cuộc trò chuyện thay đổi, nên bên gọi nên khử trùng lặp ID cuộc trò chuyện và so sánh tổng giữa các trang. `--sort created` là thứ tự ít biến động nhất cho các lần liệt kê dài.

Chẩn đoán phạm vi được ghi ra stderr. Các cuộc trò chuyện đang chờ, thất bại, chưa lập chỉ mục hoặc không được hỗ trợ nghĩa là kết quả không thể khẳng định sự vắng mặt. Phạm vi thất bại bao gồm tối đa 20 chi tiết cuộc trò chuyện có kiểu với ID cuộc trò chuyện bị ảnh hưởng, giai đoạn thất bại, mã lỗi, ranh giới đã lập chỉ mục nếu có và phân loại khôi phục; một số lượng bị bỏ qua giữ nguyên tổng khi có nhiều thất bại hơn. Tương tự, `resultsTruncated` có hai nguyên nhân riêng: giới hạn dòng hoặc hạn mức quét chung 3,5 giây làm dừng một thuật ngữ, hoặc thời hạn 4,5 giây kết thúc trong khi các đoạn trích đang được thu thập. Một kết quả khớp bị thiếu không chứng minh điều gì và `page.total` là một cận dưới. Các đoạn trích có thể bị thiếu ngay cả khi mọi thuật ngữ đã kết thúc. Mọi cuộc trò chuyện được trả về vẫn khớp tất cả các thuật ngữ. Hãy dùng một từ hiếm hơn hoặc tìm trong từng cuộc trò chuyện trước khi đưa ra kết luận phủ định. Việc xác minh nguyên văn dùng cùng mẫu ứng viên FTS có giới hạn, nên các khác biệt chỉ ở dấu câu không vượt qua giới hạn lấy mẫu. Đầu vào và kết quả công cụ được lập chỉ mục với giới hạn kích thước, nên một kết quả khớp đường dẫn bị thiếu không chứng minh đường dẫn đó chưa từng được dùng. Nếu một chế độ xem bản ghi hội thoại thay đổi sau khi trang chỉ mục được chọn, phản hồi báo cáo bao nhiêu kết quả khớp cũ đã bị gỡ. CLI cảnh báo cho mọi số dương, kể cả một trang được giữ lại một phần, và bên gọi nên chạy lại tìm kiếm. `page.hasMore` và `page.nextOffset` vẫn là nguồn có thẩm quyền. Tìm kiếm bị tắt thoát với hướng dẫn lệnh bật chính xác. Các trạng thái chỉ mục bận, hết thời hạn và không khả dụng vẫn là lỗi vận hành có thể thử lại. Các truy vấn tìm kiếm không hợp lệ thoát như lỗi đối số.

Đọc ngữ cảnh có giới hạn quanh một số thứ tự tìm kiếm trong khi ghim chế độ xem bản ghi hội thoại:

```bash
garcon-cli --runtime controller read 1785337200123456 84 \
  -B 5 -A 5 --transcript-view-id view-1

garcon-cli --runtime controller read 1785337200123456 84 \
  --before-context 3 --after-context 8 --include tools --json
```

`-B` và `-A` đếm các mục được hiển thị sau khi lọc. Theo mặc định, `read` giữ lại xương sống cuộc trò chuyện: tin nhắn người dùng và trợ lý, cập nhật tiến độ của trợ lý, tóm tắt rút gọn và thông báo cách ly chuyển tiếp. Một cập nhật tiến độ của trợ lý (`assistant-progress`) là một ghi chú cô đọng mà trợ lý viết cho người dùng trong một lượt. Nhà cung cấp trả về nó ở dạng rút ngắn, nên đừng trích dẫn nó như đầu ra nguyên văn hay như một lệnh. Các danh mục `--include` tùy chọn có thể lặp lại hoặc phân tách bằng dấu phẩy:

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`, viết tắt cho cả hai danh mục công cụ

Các mục công cụ phải được chọn rõ vì chúng có thể chiếm toàn bộ cửa sổ ngữ cảnh có giới hạn, nhưng chúng thường là bằng chứng quyết định cho lệnh, đường dẫn tệp và lỗi. Nếu chính mốc bị loại trừ, `read` thất bại và nêu tên danh mục cần thiết. Một ID chế độ xem bản ghi hội thoại được cung cấp ngăn một bản ghi hội thoại đã thay đổi hoặc đã fork trả về ngữ cảnh không khớp; hãy chạy lại tìm kiếm khi chế độ xem đã cũ.

Các yêu cầu Garcon Script là các mục `tool-calls`, còn kết quả script và thông tin cập nhật từ cuộc trò chuyện con hoặc tác vụ theo dõi là các mục `tool-results`. Một mốc bị loại trừ nêu tên danh mục cần thiết, như `--include tool-calls` hoặc `--include tool-results`. `tools` bao gồm cả hai. Các lệnh đọc CLI che mã nguồn script và bỏ qua ID trình thực thi gốc. Lệnh chỉ đọc và không bao giờ thực thi mã script đã lưu.

Đầu ra read thông thường che URL dữ liệu và cắt ngắn mỗi mục được hiển thị ở 4.000 ký tự. `read --json` giữ nguyên các giá trị đã chuẩn hóa đầy đủ trong cửa sổ có giới hạn và có thể tiết lộ đầu vào hoặc kết quả công cụ nhạy cảm khi bạn chọn các danh mục đó. Mốc chính xác là bắt buộc; khi ngữ cảnh xung quanh chạm giới hạn byte hoặc giới hạn quét của máy chủ, stderr báo cáo việc cắt ngắn. Hãy dùng `export` cho bản ghi hội thoại lưu trữ đầy đủ.

## Chờ và trạng thái {#wait-and-status}

Gắn lại vào một lượt đã được tiếp nhận mà không gửi lại prompt của nó:

```bash
garcon-cli --runtime controller wait 1785337200123456 \
  --turn 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

`wait --json` in một biên nhận lượt kết thúc. Đầu ra khả dụng chứa một giá trị `text`: phản hồi cuối đầy đủ của trợ lý được tích hợp chọn, bao gồm mọi phần văn bản của nó, không có bình luận trước đó. `start`, `resume`, `fork` có kèm prompt đồng bộ và `wait` dạng văn bản thường dùng cùng kết quả đó. Nếu phản hồi cuối được xác định rõ là rỗng, lệnh vẫn thành công mà không có văn bản trả lời; nếu lượt thành công nhưng không nhận diện được phản hồi cuối, lệnh báo cáo `no-final-response` và thoát khác 0. Các lượt thất bại và bị gián đoạn không bao giờ trả về bình luận một phần làm câu trả lời. Biên nhận thuộc về tiến trình máy chủ đang chạy và có thể hết hạn sau khi khởi động lại hoặc bị loại khỏi lưu trữ, ngay cả khi bản ghi hội thoại bền vững vẫn khả dụng.

Kiểm tra tiến độ hiện tại ở cấp cuộc trò chuyện khi không có mã định danh lượt được lưu giữ:

```bash
garcon-cli --runtime controller status 1785337200123456
garcon-cli --runtime controller status 1785337200123456 \
  --messages 20 --json
```

`status` báo cáo việc đang xử lý, các điều khiển thực thi, đầu vào đang chờ, yêu cầu cấp quyền đang chờ và 10 tin nhắn bản ghi hội thoại đã chuẩn hóa gần đây theo mặc định. Các dòng quyền dạng thông thường bao gồm đúng các mã ràng buộc (fence) lần yêu cầu cấp quyền, lần chạy và instance máy chủ cùng các lệnh cho phép và từ chối an toàn với shell khi yêu cầu hỗ trợ quyết định boolean. Các dòng có cấu trúc bao gồm mẫu trả lời có kiểu cho lựa chọn tùy chọn hoặc văn bản tự do, như được hỗ trợ bởi câu hỏi của chúng, thay vì một lệnh cho phép. Chúng vẫn hiển thị với `--messages 0` hoặc một bản ghi hội thoại không khả dụng. `--messages` chấp nhận 0 đến 200; số 0 bỏ qua việc tải bản ghi hội thoại. JSON là giao diện máy đọc ổn định; văn bản thường che thân hình ảnh và cắt ngắn các tin nhắn dài.

Khi nhà cung cấp cung cấp một lời giải thích, status bao gồm `permission reason:`; thẻ cấp quyền trên trình duyệt và bản ghi hội thoại cũng giữ lại nó. Với Claude Code, Garcon tự động phê duyệt từng yêu cầu công cụ trong cả `bypassPermissions` và `manualBypass`. `AskUserQuestion` vẫn tương tác trong cả hai chế độ.

Status là một quan sát một lần, không mang tính giao dịch. Hãy dùng `wait` với đúng ID cuộc trò chuyện và lượt đã được tiếp nhận khi cần xác định chính xác lượt nào đã kết thúc.

Gửi quyết định cho đúng yêu cầu cấp quyền đang chờ, kèm tất cả mã định danh mà status hiển thị:

```bash
garcon-cli --runtime controller permission-decision 1785337200123456 \
  permission-occurrence-id allow \
  --run run-id --server-instance server-instance-id --json
```

Trả lời một câu hỏi có cấu trúc bằng đúng các ID được `status` hiển thị:

```bash
garcon-cli --runtime controller permission-answer 1785337200123456 \
  permission-occurrence-id \
  --answers '[{"questionId":"question-id","selectedOptionIds":["option-id"]}]' \
  --run run-id --server-instance server-instance-id --json
```

`--answers` là một mảng JSON với một dòng cho mỗi câu hỏi được trả lời. Mỗi dòng có một `questionId` duy nhất và một mảng `selectedOptionIds` chứa các ID tùy chọn duy nhất. Dùng `permission-decision ... deny` để bỏ qua hoặc từ chối yêu cầu. Với một câu hỏi không có tùy chọn hoặc văn bản tự do, hãy dùng `selectedOptionIds: []`. `permission-decision ... allow` thông thường không phải câu trả lời cho một câu hỏi: nó trả về lỗi kiểm tra hợp lệ (mã thoát 2) và để câu hỏi đang chờ cho `permission-answer`.

Các câu hỏi có `allowFreeText: true` cũng chấp nhận một câu trả lời như `{"questionId":"QUESTION_ID","selectedOptionIds":[],"text":"Custom answer"}`. Văn bản thay thế lựa chọn tùy chọn trừ khi câu hỏi cũng có `allowNotes: true`. Một cách độc lập, các câu hỏi có `allowNotes: true` chấp nhận các tùy chọn đã chọn kèm một ghi chú, ví dụ `{"questionId":"QUESTION_ID","selectedOptionIds":["OPTION_ID"],"text":"Only for tests"}`. Văn bản và ghi chú phải không trống và tối đa 16 KiB UTF-8 cho mỗi câu trả lời. Bỏ qua `text` cho một câu trả lời bằng tùy chọn không có ghi chú. Mọi câu hỏi đang chờ phải có một câu trả lời. Cùng payload đó hoạt động qua bộ điều khiển và gateway CLI của trình thực thi, tùy thuộc giới hạn tổng kích thước yêu cầu của gateway. Việc che đầu vào bí mật chỉ là trình bày: các câu trả lời đã gửi vẫn là một phần của lịch sử cuộc trò chuyện.

Lệnh không bao giờ lấy hoặc thay thế yêu cầu mới nhất. Danh tính idempotency xác định của nó ràng buộc instance máy chủ, cuộc trò chuyện, lần chạy và lần yêu cầu cấp quyền trong khi toàn bộ payload cũng ràng buộc quyết định. Lặp lại cùng quyết định phát lại kết quả đã lưu giữ của nó; thử quyết định ngược lại sẽ xung đột thay vì trả lời một yêu cầu mới hơn. Các điều khiển cũ thất bại an toàn (fail closed) sau khi khởi động lại. Việc bảo vệ phát lại và xung đột áp dụng trong khi bản ghi lệnh có giới hạn vẫn được lưu giữ. Sau một lỗi nhà cung cấp chưa rõ và sau đó bản ghi bị loại khỏi lưu trữ, việc bảo vệ thử lại không còn được bảo đảm; hãy kiểm tra trạng thái quyền hiện tại trước quyết định khác. Lỗi xác nhận của nhà cung cấp được báo cáo là kết quả chưa chắc chắn và không được gửi lại tự động trong khi bản ghi đó vẫn được lưu giữ. Một quyết định mà trình thực thi chưa bao giờ nhận được, ví dụ trong khi nó đang kết nối lại, được báo cáo là chưa gửi đến và để yêu cầu đang chờ; lặp lại cùng lệnh khi trình thực thi đã sẵn sàng sẽ gửi nó.

## Siêu dữ liệu cuộc trò chuyện {#chat-metadata}

Tóm tắt API danh sách cuộc trò chuyện và bản chụp cuộc trò chuyện bao gồm `activityStatus` có thể null: `working`, `complete`, `error` hoặc `pending-user-action`. Bộ điều khiển và gateway CLI của trình thực thi trả về cùng trạng thái; điều này không thay đổi cú pháp CLI.

Bản chụp cuộc trò chuyện có thể bao gồm tác nhân và trình thực thi sở hữu mỗi lượt đang xếp hàng. Những chủ sở hữu lượt tương lai này không thay đổi chủ sở hữu bền vững hiện tại được các lệnh CLI dùng.

Đặt vòng đời và siêu dữ liệu thành các giá trị mong muốn được chỉ định rõ:

```bash
garcon-cli archive 1785337200123456
garcon-cli unarchive 1785337200123456
garcon-cli pin 1785337200123456
garcon-cli unpin 1785337200123456
garcon-cli rename 1785337200123456 "Review complete"
garcon-cli set-tags 1785337200123456 --tag review --tag complete
garcon-cli set-tags 1785337200123456 --clear
garcon-cli set-parent 1785337200123456 1785337200123457
garcon-cli set-parent 1785337200123456 --clear
```

Các lệnh này là bộ đặt trạng thái mong muốn, không phải phần bao quanh các tuyến bật/tắt. Lặp lại một lệnh sẽ hội tụ mà không sắp xếp lại hay phát ra thay đổi khác. Ghim và lưu trữ là các nhóm thứ tự loại trừ lẫn nhau. `set-tags` thay thế toàn bộ tập đã chuẩn hóa, kể cả thẻ `cli`; `--clear` là tập rỗng được chỉ định rõ. Mỗi lệnh hỗ trợ `--json` và báo cáo liệu trạng thái có thẩm quyền đã thay đổi. Các trình ghi siêu dữ liệu đồng thời dùng ngữ nghĩa ghi cuối thắng. Xác nhận thao tác thay đổi bị mất hoặc sai định dạng và lỗi máy chủ chưa rõ báo cáo kết quả chưa chắc chắn, không chứng minh yêu cầu chưa từng đến. Hãy kiểm tra giá trị hiện tại trước khi thử lại; các thao tác thay đổi siêu dữ liệu và bảo trì tìm kiếm không được thử lại tự động. Việc kiểm tra hợp lệ có cấu trúc và các lần từ chối trước khi gửi vẫn là xác định. CLI đối chiếu mọi lần lưu thẻ chưa chắc chắn trước đó với `GET chats/tags`, rồi dùng `PUT chats/tags` nguyên tử đặt tập mong muốn. `PATCH chats/tags` trên trình duyệt giữ đường cơ sở so sánh-và-đặt của nó. Hãy nâng cấp bộ điều khiển và worker cùng lúc cho thay đổi API được chuyển tiếp này (bản sửa đổi giao thức trình thực thi 12).

`set-parent` thiết lập, thay đổi hoặc gỡ liên kết ủy quyền với cuộc trò chuyện mẹ theo ID cuộc trò chuyện chính xác. Các fork và phần tiếp nối bàn giao có thể được gán mà không thay đổi tổ tiên của chúng. Cả hai cuộc trò chuyện có thể đang chạy, đã lưu trữ hoặc ở các trình thực thi khác nhau; độ sẵn sàng của trình thực thi đích không liên quan. Garcon không cho phép chọn chính cuộc trò chuyện đó làm cuộc trò chuyện mẹ hoặc tạo vòng lặp ủy quyền. Việc kiểm tra này bỏ qua quan hệ nguồn gốc. Sau khi đổi liên kết, tác nhân của cuộc trò chuyện mẹ mới có quyền tiếp tục, dừng hoặc xóa cuộc trò chuyện con theo ủy quyền. Tác nhân của cuộc trò chuyện mẹ cũ mất quyền này. Công việc đã được tiếp nhận và người nhận kết quả của nó vẫn không thay đổi. Đặt cuộc trò chuyện mẹ không thực thi công việc, không sao chép ngữ cảnh và không đăng ký thông báo hoàn tất. Các ứng dụng web đang mở tự động làm mới việc lồng nhau và bộ lọc theo cuộc trò chuyện mẹ. Bản đồ trò chuyện chỉ hiển thị quan hệ nguồn gốc do fork hoặc bàn giao bất biến, nên việc gán không thay đổi cấu trúc liên kết của nó.

Các fork thông thường và phần tiếp nối `/handoff` bắt đầu mà không có cuộc trò chuyện mẹ. Các lần bắt đầu bằng lệnh tác nhân `fork="true"` ghi rõ cả cuộc trò chuyện mẹ và mốc nguồn đã sao chép của chúng. Chỉ riêng quan hệ nguồn gốc không cấp quyền điều khiển được ủy quyền nào.

Chỉnh sửa cuộc trò chuyện mẹ từ trình duyệt và CLI dùng ngữ nghĩa ghi cuối thắng. Một lần lưu chưa chắc chắn có thể đã thay đổi quan hệ hiện tại và thẩm quyền được ủy quyền. Hãy kiểm tra danh sách trước khi thử lại có chủ đích; `PUT chats/parent` tiếp theo đối chiếu mọi lần lưu chưa được xác nhận trước khi áp dụng giá trị mong muốn của nó. Không có thử lại tự động hay endpoint phục hồi riêng. Việc xóa cuộc trò chuyện mẹ vẫn không theo tầng. Bản sửa đổi giao thức trình thực thi 45 tách ủy quyền và quan hệ nguồn gốc trong payload cuộc trò chuyện được chuyển tiếp; hãy nâng cấp bộ điều khiển, worker, trình duyệt và CLI cùng lúc. Các gói JSON tự động hóa CLI dùng lược đồ 2. Di chuyển không gian làm việc 10 chuyển lược đồ sổ đăng ký 5 sang 6 mà không viết lại bản ghi hội thoại. Các bản ghi ủy quyền cũ giữ lại cuộc trò chuyện mẹ của chúng nhưng không thể khôi phục quan hệ nguồn gốc của bản chụp chưa được ghi. Bản nâng cấp không tương thích với các tệp nhị phân cũ hơn.

## Xuất {#export}

Xuất toàn bộ bản ghi hội thoại tại một mốc sổ bản ghi được ghim dưới dạng Markdown hoặc XML:

```bash
garcon-cli --runtime controller export 1785337200123456
garcon-cli --runtime controller export 1785337200123456 \
  --format xml --exclude tools --exclude reasoning \
  --output transcript.xml
```

Không có `--output`, stdout chỉ chứa tài liệu. Đầu ra tệp là riêng tư và nguyên tử; đường dẫn đã tồn tại bị từ chối trừ khi có `--force`.

Markdown dành cho người và tác nhân đọc. XML dùng các phần tử có kiểu được chỉ định rõ và là định dạng có cấu trúc có thẩm quyền. Cả hai đều giữ các số thứ tự bền vững để các khoảng trống do lọc vẫn hiển thị.

`--exclude` có thể lặp lại hoặc phân tách bằng dấu phẩy. Các danh mục là:

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`, viết tắt cho cả hai danh mục công cụ

Tin nhắn người dùng và trợ lý, tóm tắt rút gọn và các công bố cách ly chuyển tiếp không thể bị loại trừ. Việc loại trừ áp dụng cho các mục cấp cao nhất; loại trừ lời gọi công cụ không gỡ một công cụ được yêu cầu nằm trong một mục quyền được giữ lại.

Các cập nhật tiến độ của trợ lý là một phần của xương sống đó. Markdown liệt kê chúng dưới `Assistant progress` và XML dùng phần tử `<assistant-progress>`, để chúng vẫn phân biệt được với văn bản trợ lý nguyên văn. Nhà cung cấp trả về chúng ở dạng cô đọng; đừng trích dẫn chúng như lời nói chính xác của trợ lý. Cùng nhãn đó, `Assistant Progress`, được dùng trong bản ghi hội thoại văn bản thường của một chia sẻ.

Các yêu cầu Garcon Script là các mục `tool-calls`, còn kết quả script và thông tin cập nhật từ cuộc trò chuyện con hoặc tác vụ theo dõi là các mục `tool-results`. Việc xuất dùng phép chiếu đã che thông tin. Một yêu cầu script giữ danh tính công cụ và loại của nó với mã nguồn được thay bằng `{unavailable: 'redacted'}`, và một kết quả script bỏ qua ID trình thực thi gốc. Các yêu cầu sai định dạng, hỗn hợp hoặc quá lớn xuất hiện dưới dạng mục giữ chỗ bị từ chối kèm mã lỗi khung của chúng.

Export đọc sổ bản ghi có thẩm quyền của Garcon qua máy chủ đã xác thực đang chạy. Các tham chiếu phiên gốc và siêu dữ liệu riêng của nhà cung cấp không đi vào phép gộp đã chuẩn hóa. Chia sẻ vẫn tách biệt: tính năng Chia sẻ tạo một bản chụp công khai và lưu lại bản đó, trong khi export đọc sổ bản ghi riêng tư hiện tại mà không thay đổi một chia sẻ.

Việc xuất, chia sẻ và tạo tài nguyên bàn giao dùng chung giới hạn bốn bản chụp bản ghi hội thoại đang xử lý cho mỗi bộ điều khiển. Việc tiếp nhận diễn ra trước khi đọc bản chụp và được giữ qua suốt quá trình kết xuất. Các yêu cầu vượt quá thất bại với HTTP 503 `TRANSCRIPT_WORK_BUSY` có thể thử lại; chúng không được xếp hàng hay thử lại tự động. Mỗi Worker bản ghi hội thoại cũng nhận tối đa tám công việc đang chờ sau công việc đang hoạt động của nó.

## Tài nguyên bàn giao {#handoff-artifacts}

Tạo một phép chiếu XML có giới hạn để tóm tắt toàn cuộc trò chuyện:

```bash
garcon-cli --runtime controller handoff 1785337200123456 \
  --context-window-size 131072 --output handoff.xml
```

`handoff` chỉ đọc: nó không tạo cuộc trò chuyện, không thay đổi tác nhân hay chủ sở hữu, không bắt đầu lần chạy và không thêm dòng nào vào bản ghi hội thoại.

Cửa sổ ngữ cảnh là dung lượng token của mô hình tiêu thụ. Garcon giới hạn tài nguyên ở 75% dung lượng đó bằng một ước tính chung, để lại chỗ cho hướng dẫn và phản hồi. Mức dùng token thay đổi theo mô hình.

Mỗi phần tử nguồn được giữ lại mang số thứ tự bền vững của nó. Các dấu khoảng trống và biên nhận tệp công bố các mục bị bỏ qua hoặc được tóm lược, chế độ xem và mốc bản ghi hội thoại, mức sử dụng ước tính, số byte và SHA-256.

Các cập nhật tiến độ của trợ lý được giữ lại dưới dạng phần tử `<assistant-progress>`. Dưới hạn mức chặt, chúng được xếp hạng ngay dưới văn bản trợ lý và chia sẻ mức ưu tiên với các lời gọi read, grep, glob và list.

Dùng tài nguyên bàn giao cho việc tổng hợp cấp cao toàn diện. Dùng xuất XML đầy đủ cho việc liệt kê và trích dẫn chính xác.

## Truyền nhận bất đồng bộ và định hướng {#asynchronous-delivery-and-steering}

`resume-async` gửi tới một cuộc trò chuyện hiện có và trở về ngay khi Garcon tiếp nhận nó. Lượt vẫn hiển thị và có thể dừng trong SPA và kế thừa cài đặt thực thi đã lưu của cuộc trò chuyện đích.

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  "Implement the reviewed changes and run the focused tests."
```

Nếu đích đang bận, lệnh thoát với mã `3` mà không xếp hàng hay định hướng. Truyền `--allow-steer` để gửi vào lượt đang hoạt động. `--allow-steer` không bao giờ xếp hàng:

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  --allow-steer \
  --message-title "New blocker" \
  --message-style error \
  "Also update the migration test."
```

Đầu ra thành công nêu rõ `delivery: new-turn|steer` và ID lượt đã được tiếp nhận. `--json` phát ra một gói JSON có phiên bản với chính xác biên nhận, delivery, cuộc trò chuyện mẹ, quan hệ nguồn gốc, instance máy chủ và không gian làm việc. Với định hướng, `steerAcknowledgement` báo cáo `submitted` khi Garcon đã ghi hướng dẫn mà không có biên nhận từ nhà cung cấp, hoặc `confirmed` khi nhà cung cấp đã xác nhận nó. Đầu ra thông thường đánh dấu các lần gửi chưa được xác nhận. Không lời xác nhận nào bảo đảm mô hình đã tuân theo hướng dẫn. Garcon giới hạn số lần thử lại khi có tranh chấp giữa lần chạy và định hướng. Hãy kiểm tra phản hồi trước khi gửi lại hướng dẫn chưa được xác nhận.

Qua một gateway trình thực thi, cả hai lệnh tiếp tục trước tiên đọc một bản chụp một tin nhắn. Cuộc trò chuyện phải trong phạm vi và bên gọi cần **Siêu dữ liệu cuộc trò chuyện** và **Đọc bản ghi hội thoại**. Sau đó cả hai thử Run, vốn yêu cầu **Bắt đầu và tiếp tục cuộc trò chuyện**, ngay cả khi cuộc trò chuyện đang bận.

- `resume-async` kế thừa chế độ quyền đã lưu, kể cả `manualBypass` và `bypassPermissions`. Một cuộc trò chuyện đang rảnh có thể bắt đầu mà không cần **Điều khiển cuộc trò chuyện đang chạy** hay quyền “Phản hồi yêu cầu cấp quyền của nhà cung cấp”.
- `--allow-steer` chỉ thay đổi việc gửi khi bận. Chỉ một lần từ chối Run xác định với HTTP 409 `SESSION_BUSY` mới cho phép một lần thử Steer, thao tác này còn yêu cầu quyền “Điều khiển cuộc trò chuyện đang chạy”. Chỉ có quyền này thì chưa đủ để định hướng qua lệnh trên. Một lần từ chối sẽ kết thúc việc gửi. Nếu lượt kết thúc trước Steer, CLI có thể thử lại Run ban đầu.
- `resume` cùng tác nhân đồng bộ không bao giờ định hướng. Trên một cuộc trò chuyện đang rảnh được lưu với một trong hai chế độ bỏ qua kiểm tra quyền, hãy chọn rõ một chế độ được hỗ trợ bằng `--permissions`, nếu không Run trả về HTTP 422 `EXPLICIT_BYPASS_REQUIRED`. Một Run được chuyển tiếp mới trên một cuộc trò chuyện đang bận trả về HTTP 409 `SESSION_BUSY` trước. Một chế độ được chỉ định rõ dùng danh mục của trình thực thi sở hữu và mốc sở hữu (epoch) hiện tại của cuộc trò chuyện.
- Để đọc biên nhận, cần có quyền “Điều khiển cuộc trò chuyện đang chạy”, độc lập với việc tiếp nhận. Điều này cũng áp dụng cho `start` đồng bộ và `fork` có kèm prompt. Một lần từ chối biên nhận không hủy một lượt đã được tiếp nhận.

Xem [các thao tác được chuyển tiếp và kiểm tra quyền](./executor/cli.md#forwarding-allowlist) để biết từng yêu cầu và các quyền bổ sung như Bảo trì cho thẻ.

Các câu hỏi bất đồng bộ của Codex là tin nhắn hội thoại, không phải quyền đang chờ. Trong trình duyệt, mỗi câu hỏi nội tuyến có thể được trả lời độc lập trong khi tác nhân tiếp tục làm việc. Các câu trả lời dùng cùng chính sách định hướng-hoặc-bắt-đầu như `resume-async --allow-steer`, không bao giờ dùng hàng đợi hay `permission-answer`. CLI có thể gửi một câu trả lời văn bản có ngữ cảnh qua `resume-async --allow-steer`; không có lệnh chọn câu hỏi riêng.

Các câu trả lời đã gửi vẫn là tin nhắn bản ghi hội thoại thông thường. Một câu trả lời đã ghi hoặc một lần định hướng thành công không chứng minh mô hình đã đọc nó. Các câu hỏi vẫn có thể trả lời sau khi một lượt kết thúc, nhưng các điều khiển từ quyền sở hữu tác nhân trước đó chỉ đọc. Bản nháp biểu mẫu chưa gửi và việc bỏ qua cục bộ tồn tại qua việc chuyển cuộc trò chuyện trong tab, không qua việc tải lại trình duyệt. Tải lại gốc giữ các câu hỏi có cấu trúc khi lịch sử gốc cung cấp chúng; các bản ghi cũ mơ hồ vẫn là văn bản thay vì biểu mẫu tương tác được đoán.

Mã thoát CLI:

| Mã | Ý nghĩa |
| --- | --- |
| `0` | Lệnh hoàn tất thành công |
| `1` | Lượt tác nhân đã được tiếp nhận thất bại |
| `2` | Đối số, lựa chọn hoặc yêu cầu không hợp lệ |
| `3` | Kết quả vận hành, truyền tải, bận hoặc không khả dụng |
| `4` | Lượt đã được tiếp nhận đã bị dừng hoặc cuộc trò chuyện của nó đã bị xóa |
| `130` | Lệnh terminal bị gián đoạn |

## Hàng trình bày và dừng {#presentation-rows-and-stop}

`add-row` thêm một hàng chỉ để trình bày bền vững mà không gửi công việc cho tác nhân. Nó bị loại khỏi ngữ cảnh mô hình và tìm kiếm bản ghi hội thoại.

```bash
garcon-cli --runtime controller add-row 1785337200123456 \
  --color 7c3aed,c4b5fd \
  --markdown \
  --collapsible \
  --title "Consultation status" \
  "**The architecture review is complete.**"
```

`add-row --json` phát ra một gói JSON có phiên bản chứa phản hồi máy chủ tương quan đầy đủ, bao gồm số thứ tự bền vững, chế độ xem bản ghi hội thoại, cách trình bày, định dạng, công bố, dấu thời gian và liệu hàng đã được thêm hay phát lại dưới dạng trùng lặp.

`stop` ngắt lượt đang hoạt động qua cùng lệnh với nút Dừng của SPA:

```bash
garcon-cli --runtime controller stop 1785337200123456
```

`stop --json` phát ra một gói JSON có phiên bản với biên nhận dừng theo phạm vi cuộc trò chuyện, kết quả có thẩm quyền và trạng thái điều khiển thực thi. Nếu thao tác dừng không trả về ID lượt bị ảnh hưởng, CLI sẽ không tự tạo ID này.

Nếu có tin nhắn đang xếp hàng, việc dừng sẽ tạm dừng hàng đợi. Hãy tiếp tục hàng đợi trong Garcon trước khi gửi một lượt trực tiếp mới. Ctrl-C chỉ tách terminal ra và không gửi Dừng.

## Quy tắc kết nối {#connection-rules}

CLI kết nối tới một bộ điều khiển hoặc trình thực thi chạy dưới cùng tài khoản hệ điều hành:

- `--config-dir <directory>` / `GARCON_CONFIG_DIR` chọn thư mục gốc cấu hình (mặc định `~/.garcon`, hoặc `%USERPROFILE%\.garcon` trên Windows).
- `--runtime auto|controller|executor` / `GARCON_RUNTIME` chọn vai trò (mặc định `auto`).

Các cờ ghi đè biến môi trường; giá trị môi trường rỗng được coi là chưa đặt. Các cờ không gian làm việc chỉ cấu hình lưu trữ bộ điều khiển. CLI biết không gian làm việc đang hoạt động từ bộ điều khiển. Nó không dùng URL web của bộ điều khiển, ngay cả khi listener web dùng `--port 0` hoặc một tiền tố đường dẫn. Hãy nâng cấp CLI, bộ điều khiển và worker cùng lúc. `--server` và `--runtime-origin` không còn được chấp nhận; hãy xóa chúng khỏi lệnh và script khởi chạy. Các tệp `runtime.json` còn sót từ các phiên bản trước không được dùng và có thể bị xóa; không tiến trình Garcon hiện tại nào đọc chúng.

Trên Linux và macOS, bộ điều khiển lắng nghe tại `<config-dir>/.ipc/cli.sock` và trình thực thi tại `<config-dir>/executor/.ipc/cli.sock`. Các thư mục và socket là riêng tư của chủ sở hữu. Mỗi đường dẫn socket đầy đủ phải vừa trong **103 byte**, kể cả thư mục và tên tệp; nếu không, hãy chọn thư mục gốc cấu hình ngắn hơn. Dùng hệ thống tệp hỗ trợ socket Unix cục bộ. Windows gốc dùng một pipe có tên cục bộ riêng tư cho mỗi thư mục gốc cấu hình, tài khoản và vai trò. Không có tệp khám phá cổng, token bearer, proxy, chuyển hướng hay phương án dự phòng TCP cho kết nối CLI cục bộ. Trong container hoặc WSL, hãy chạy CLI trong cùng môi trường với endpoint của nó; chỉ chia sẻ thư mục cấu hình không chia sẻ kết nối đang hoạt động.

`auto` chỉ chọn khi có đúng một endpoint. Nếu cả hai cùng có mặt, hãy chọn `--runtime controller` hoặc `--runtime executor`, ngay cả khi một endpoint đã cũ hoặc đang bận. Nếu không có cái nào, hãy khởi động vai trò dự định hoặc sửa thư mục gốc cấu hình. Một vai trò được chỉ định rõ chỉ kiểm tra endpoint riêng của nó. Sau khi chọn, một endpoint cũ, chủ sở hữu sai, gateway bị từ chối hoặc bộ điều khiển bị ngắt kết nối sẽ làm lệnh thất bại thay vì chọn vai trò kia. Một socket cũ sau khi gặp sự cố được tiến trình hợp lệ tiếp theo cho vai trò đó thu hồi, không phải CLI. Chẩn đoán được ghi ra stderr, không phải stdout JSON.

Mọi kết nối đều xác minh tiến trình ở đầu bên kia qua hệ điều hành. CLI ghi lại thế hệ endpoint cục bộ và instance bộ điều khiển trước khi chạy một lệnh. Nó sẽ không gửi một thao tác đang chờ qua endpoint thay thế hay thử lại nó với bộ điều khiển mới. Hãy bắt đầu một lần gọi mới để kết nối tới instance hiện tại; khôi phục các lần ghi chưa chắc chắn theo quy tắc riêng của thao tác.

Trên Unix, `SIGTERM`, `SIGINT`, `SIGHUP` và `SIGQUIT` yêu cầu máy chủ gốc, bộ điều khiển hoặc trình thực thi tắt theo thứ tự. Lặp lại các tín hiệu này không buộc thoát. Trên Windows, Ctrl-C yêu cầu tắt; Ctrl-Break và đóng console không chạy trình xử lý tắt của Garcon.

Bộ điều khiển và trình thực thi truyền `GARCON_CONFIG_DIR` đã phân giải và `GARCON_RUNTIME` được chỉ định rõ của chúng cho các tiến trình con của nhà cung cấp và terminal. Các lệnh tiếp theo được tạo và tiền tố thử lại ticket mang thư mục gốc và vai trò được chỉ định rõ đó. Trình thực thi vẫn cần quyền CLI riêng của không gian làm việc. Đừng làm yếu các quy tắc sandbox của nhà cung cấp để tới một endpoint cục bộ.

Chạy `garcon-cli --help` để xem tham chiếu lệnh và tùy chọn đầy đủ.
