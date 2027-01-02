---
title: "Quy trình làm việc với CLI"
description: "Khám phá trình thực thi và mô hình, bắt đầu cuộc trò chuyện hiển thị, chờ đúng lượt và kiểm tra kết quả chưa chắc chắn qua CLI của Garcon."
---

CLI Rust gốc được phát hành cùng bộ điều khiển và trình thực thi. Các tệp nhị phân phát hành chạy mà không cần Bun hay bộ công cụ Rust. CLI vận hành các cuộc trò chuyện Garcon hiển thị thông thường thông qua một bộ điều khiển đang chạy. Hãy chạy `garcon-cli` dưới cùng tài khoản hệ điều hành với bộ điều khiển hoặc trình thực thi. Hãy khám phá chính xác tác nhân, mô hình và nhà cung cấp thay vì đoán ID.

## Runtime và đích thực thi {#runtime-and-execution-target}

`--config-dir` chọn thư mục gốc cấu hình cục bộ. `--runtime controller|executor|auto` chọn nguồn gốc cục bộ đã xác thực. `--executor local|<uuid>` chọn nơi công việc mới chạy thông qua nguồn gốc đó. Các tùy chọn này không thể thay thế cho nhau.

CLI kết nối qua IPC cục bộ riêng tư. Việc tự động chọn hoạt động khi chỉ có đúng một vai trò có endpoint. Nếu cả hai cùng tồn tại, hãy chỉ rõ vai trò. Trong Docker, hãy chạy CLI bên trong container. Xem [quy tắc kết nối](/vi/cli-reference/#connection-rules).

Việc dùng gateway từ xa yêu cầu [quy tắc CLI](/vi/permissions/#cli-rules) của worker cho phép thao tác và đích. Quản trị trình thực thi là một công tắc riêng. Các lệnh tiếp tục và fork giữ nguyên trình thực thi đã lưu của cuộc trò chuyện và từ chối tùy chọn `--executor` thay thế.

## Khám phá và bắt đầu {#discover-and-start}

```sh
garcon-cli --runtime controller executor list --json
garcon-cli --runtime controller list agents --json
garcon-cli --runtime controller list models --executor <executor-id> --agent codex --json
garcon-cli --runtime controller start-async \
  --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes without editing files.'
```

Các lệnh bắt đầu xuyên trình thực thi yêu cầu một `--cwd` tuyệt đối được chỉ định rõ. CLI không mở rộng `~` từ xa hay kiểm tra đường dẫn đó trên máy của chính nó. Thêm `--parent <chat-id>` cho quan hệ ủy quyền; nó không kế thừa cài đặt hay sao chép ngữ cảnh.

`start` sẽ chờ; `start-async` trả về ID cuộc trò chuyện và lượt đã được tiếp nhận. Cả hai đều tạo công việc hiển thị. `--json` cho kết quả có cấu trúc; chẩn đoán được ghi ra stderr. Hãy giữ cả hai ID để chờ đúng lượt.

## Tiếp tục và kiểm tra {#resume-and-inspect}

```sh
garcon-cli --runtime controller resume-async <chat-id> 'Check the regression test.'
garcon-cli --runtime controller status <chat-id> --messages 20
garcon-cli --runtime controller wait <chat-id> --turn <turn-id> --json
garcon-cli --runtime controller stop <chat-id>
```

Truyền đúng ID lượt đã nhận cho `wait` để lệnh không trả về kết quả của lượt sau. `resume-async --allow-steer` cho phép định hướng lượt đang hoạt động khi được hỗ trợ. Quyết định về quyền cần danh tính của yêu cầu hiện tại; hãy lấy trạng thái mới thay vì phê duyệt một yêu cầu cũ.

### Tiếp tục qua gateway của trình thực thi {#resuming-through-an-executor-gateway}

Cả hai lệnh tiếp tục đều cần một cuộc trò chuyện trong phạm vi, **Siêu dữ liệu cuộc trò chuyện và đoạn mẫu** và **Đọc bản ghi hội thoại** cho bản chụp, rồi **Bắt đầu và tiếp tục cuộc trò chuyện** cho lần chạy.

- `resume-async` kế thừa quyền đã lưu, kể cả `manualBypass` và `bypassPermissions`. Với `--allow-steer`, chỉ một lần chạy đang bận (409 `SESSION_BUSY`) mới dẫn đến Định hướng. Điều đó cũng yêu cầu **Điều khiển cuộc trò chuyện đang chạy**. Một thao tác bị từ chối sẽ kết thúc nỗ lực.
- `resume` cùng tác nhân không bao giờ định hướng. Để bắt đầu một lượt trên cuộc trò chuyện đã lưu với một trong hai chế độ bỏ qua kiểm tra quyền, hãy chọn một chế độ được hỗ trợ bằng `--permissions`.
- **Điều khiển cuộc trò chuyện đang chạy** cũng cần thiết để đọc biên nhận. Nếu việc thăm dò trạng thái thất bại trên cùng bộ điều khiển sau `start`, `resume` hoặc một lệnh `fork` có kèm prompt, việc thực thi có thể vẫn tiếp diễn. Hãy kiểm tra ID cuộc trò chuyện và lượt được in ra stderr trước khi gửi lại. Stdout JSON vẫn trống.

## Nhóm lệnh tham chiếu {#reference-families}

| Tác vụ | Lệnh |
| --- | --- |
| Danh mục | `list agents`, `list models`, `list providers`, khám phá đoạn mẫu |
| Thực thi | `start`, `start-async`, `resume`, `resume-async`, `fork`, `fork-async`, `wait`, `status`, `stop` |
| Ngữ cảnh | `chats`, `search`, `read`, `export`, `handoff`, `lookup-native-session` |
| Tổ chức | Đổi tên, gắn thẻ, lưu trữ và các thao tác siêu dữ liệu được mô tả trong trợ giúp CLI |
| Phê duyệt | `permission-decision`, `permission-answer` |
| Bản ghi công việc | `ticket list/read/create/update/claim/release/close` và các thao tác liên quan |
| [Tab trình duyệt](/vi/browser/) | `browser open`, `browser snapshot`, `browser release` |
| [Lịch chạy](/vi/schedules/) | `schedule list`, `schedule show`, `schedule history`, `schedule disable` |
| Máy | `executor list/create/update/connection/wait/enable/disable/delete` và gán nhà cung cấp |

Xem [tham chiếu CLI](/vi/cli-reference/) để có ví dụ đầy đủ hoặc chạy `garcon-cli --help` để xem các lệnh trong bản cài đặt của bạn.

## Thao tác thay đổi và thử lại {#mutations-and-retries}

Đừng tự động thử lại lệnh tạo trình thực thi, bắt đầu cuộc trò chuyện hay thao tác thay đổi khác sau khi mất phản hồi. Hãy kiểm tra trạng thái trước. Các thao tác thay đổi ticket có danh tính thử lại chống trùng lặp riêng: hãy giữ ID yêu cầu đã in, ID kho, payload và runtime đã phân giải. Một vai trò hoặc trình thực thi khác là một thẩm quyền khác và không khử trùng lặp lần ghi ban đầu.
