---
title: "Lưu trữ, sao lưu và nâng cấp"
description: "Sao lưu dữ liệu bộ điều khiển, ticket và trạng thái gốc của tác nhân, bảo vệ thông tin xác thực riêng tư và nâng cấp các bản build Garcon khớp nhau cùng lúc."
---

Hãy sao lưu dữ liệu bộ điều khiển, kho mã dự án và trạng thái gốc của trình thực thi như những thứ khác nhau. Bản sao lưu bộ điều khiển không chứa mọi bản checkout từ xa hay lịch sử gốc của mọi tác nhân.

## Quyền sở hữu lưu trữ {#storage-ownership}

| Vị trí | Chủ sở hữu và mục đích |
| --- | --- |
| `~/.garcon`, hoặc `--config-dir` | Cấu hình bộ điều khiển, thông tin xác thực, không gian làm việc và khám phá runtime |
| Không gian làm việc đã chọn của bộ điều khiển | Siêu dữ liệu cuộc trò chuyện, sổ bản ghi, ticket, lịch, [quy trình](/vi/workflows/) đã lưu và nhật ký lần chạy của chúng |
| `<config-dir>/executor` | Trạng thái worker, dữ liệu tích hợp và thông tin xác thực listener |
| Thư mục gốc của tác nhân | Đăng nhập theo nhà cung cấp và lịch sử phiên gốc trên từng trình thực thi |
| Thư mục dự án | Kho mã và tệp làm việc trên máy sở hữu chúng |
| Bộ nhớ trình duyệt | Bố cục, tùy chọn, nội dung lưu trong bộ nhớ đệm và bản nháp cục bộ của trình soạn thảo/ô soạn tin nhắn |

`--workspace` và `--workspace-dir` chọn lưu trữ của bộ điều khiển. Chúng không di chuyển trạng thái trình thực thi hay thay đổi việc khám phá thư mục gốc cấu hình của CLI. Hai bộ điều khiển không thể dùng chung lưu trữ của vai trò bộ điều khiển; các worker độc lập cần thư mục gốc riêng.

## Thực hiện sao lưu {#take-a-backup}

Để có bản sao lưu nhất quán đơn giản nhất, hãy dừng tiếp nhận việc mới, chờ công việc đang chạy kết thúc, dừng bộ điều khiển và các worker liên quan, rồi sao chép trạng thái riêng và dữ liệu dự án của chúng. Giữ nguyên quyền sở hữu tệp và hạn chế truy cập: trạng thái xác thực, bí mật trình thực thi, khóa nhà cung cấp và thông tin đăng nhập gốc đều nhạy cảm.

Ticket nằm trong một cơ sở dữ liệu SQLite độc lập. Quy trình dùng `workflows.sqlite` cùng một tệp `workflow-runs/<id>/journal.sqlite` cho mỗi lần chạy. Đừng chỉ sao chép một tệp cơ sở dữ liệu đang chạy mà bỏ qua WAL của nó. Hãy dùng API sao lưu trực tuyến của SQLite hoặc `VACUUM INTO` để sao lưu khi đang chạy, hoặc dừng tiến trình sở hữu trước khi sao chép toàn bộ trạng thái của nó. Chỉ mục tìm kiếm bản ghi hội thoại dẫn xuất có thể được dựng lại, nhưng điều đó không làm dữ liệu ticket hay bản ghi hội thoại đã ghi trở nên có thể bỏ đi.

Bản nháp cục bộ trong trình duyệt không thay thế được việc lưu tệp hay sao lưu máy chủ. Hãy lưu những chỉnh sửa quan trọng trước khi xóa dữ liệu trang web hoặc đăng xuất. Bản chụp bản ghi hội thoại công khai và bản xuất đã tải xuống là những bản sao bổ sung cần tính đến.

## Volume Docker {#docker-volumes}

Tệp Compose của bộ điều khiển lưu bền dữ liệu Garcon, cấu hình tác nhân, kỹ năng, lịch sử Claude/Codex/Cursor/Factory/Pi, dữ liệu và trạng thái XDG của OpenCode, trạng thái thiết bị Amp và cấu hình SSH trong các volume được đặt tên. Hãy bao gồm cả volume `gemini-home` của Google Antigravity, được gắn tại `/home/garcon/.gemini`. Compose của worker dùng các volume riêng, bao gồm `executor-gemini-home` cho cùng đường dẫn đó.

Hãy sao lưu hồ sơ Vercel fx tại `/home/garcon/.fx` trong mỗi container. Bộ điều khiển dùng `fx-home` cho trình thực thi Local của nó. Worker độc lập dùng `executor-fx-home`. Các volume này chứa phiên gốc và có thể chứa thông tin xác thực.

Dùng một dự án Compose riêng cho mỗi worker. Giữ các volume của bộ điều khiển và worker tách biệt. `docker compose down` giữ lại các volume được đặt tên; `docker compose down -v` xóa chúng vĩnh viễn.

Hãy sao lưu riêng bind mount của dự án. Việc đổi image không cài các công cụ ngôn ngữ của máy chủ vào container; hãy giữ hướng dẫn dựng image phái sinh cùng cấu hình triển khai của bạn.

## Nâng cấp đồng bộ {#upgrade-together}

Đọc các thay đổi liên quan, sao lưu và chờ công việc đang chạy kết thúc trước khi nâng cấp. Bộ điều khiển, worker, CLI và tài nguyên trình duyệt phải thống nhất về giao thức hiện tại. Chuỗi phiên bản gói khớp nhau là chưa đủ; hãy dùng cùng một bản sửa đổi nguồn hoặc tag image `sha-<full commit SHA>`.

Với bản cài đặt dạng gói, hãy chạy lại [trình cài đặt ổn định hoặc Canary](/vi/installation/#updates) trên từng máy và khởi động lại. Giữ một bản sao của đúng gói đó nếu bạn cần tái tạo một triển khai Canary.

Với bản checkout, hãy cập nhật đến bản sửa đổi đã chọn, lặp lại [bản build từ mã nguồn](/vi/installation/#source-installation) và khởi động lại. Với tag Docker thay đổi theo thời gian:

```sh
docker compose pull garcon
docker compose up --no-build -d
```

Pull image mới và tạo lại từng worker bằng tệp Compose riêng và image khớp. Mở lại trình duyệt để tải tài nguyên hiện tại. Xác nhận đăng nhập, độ sẵn sàng của trình thực thi, danh mục mô hình, quyền truy cập tệp và một cuộc trò chuyện vô hại trước khi tiếp tục tự động hóa.

## Khôi phục và xác minh {#restore-and-verify}

Dừng các tiến trình liên quan trước khi khôi phục dữ liệu. Đặt đúng UID/GID và giới hạn quyền truy cập tệp cho tài khoản sở hữu. Giữ danh tính bộ điều khiển và worker khớp với các tham chiếu cuộc trò chuyện đã lưu. Khôi phục dữ liệu gốc của tác nhân trên trình thực thi sở hữu nó, không phải trên bộ điều khiển chỉ vì bộ điều khiển điều phối cuộc trò chuyện đó.

Bản sao lưu xác thực cũ có thể bật lại các lần đăng nhập cũ; hãy thu hồi hoặc xoay thông tin xác thực cho phù hợp. Việc khôi phục tệp không dựng lại thực thi đang hoạt động hay các phản hồi trong bộ nhớ. Hãy kiểm tra công việc chưa chắc chắn và lịch sử gốc trước khi thử lại. Hãy thử khôi phục bản sao lưu riêng trước khi dựa vào nó để phục hồi.
