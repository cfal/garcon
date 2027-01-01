---
title: "Kết nối một máy"
description: "Kết nối một worker Garcon theo một trong hai hướng với TLS, thông tin xác thực riêng tư, kiểm tra độ sẵn sàng và quy tắc CLI tùy chọn."
---

Cấu hình cả hai đầu với cùng bản build Garcon. URL kết nối chứa bí mật: đừng để chúng xuất hiện trong commit, ảnh chụp màn hình, bản ghi hội thoại của tác nhân, đối số dòng lệnh và nhật ký thông thường.

## Chọn một hướng {#choose-a-direction}

| Kết nối | Dùng khi |
| --- | --- |
| [Worker → bộ điều khiển](#worker-connects-outward) | Worker truy cập được bộ điều khiển nhưng không nhận lưu lượng đến. |
| [Bộ điều khiển → worker](#controller-connects-to-a-listener) | Worker có một địa chỉ ổn định mà bộ điều khiển truy cập được. |

Mũi tên cho biết máy nào mở kết nối. Sau khi kết nối, lưu lượng đi theo cả hai chiều.

## Chuẩn bị bộ điều khiển {#prepare-the-controller}

Với bộ điều khiển đứng sau proxy TLS, hãy tự đặt URL công khai của nó. Nếu được gắn dưới một đường dẫn, hãy cấu hình cả hai giá trị nhất quán:

```sh
garcon-controller \
  --base-path /garcon \
  --public-url https://controller.example.com/garcon/
```

Điều này giữ cấu hình bind loopback mặc định cho proxy trên máy chủ của bộ điều khiển. Với container hoặc máy chủ proxy riêng, hãy bind vào giao diện mạng truy cập được và hạn chế truy cập backend trực tiếp. Giữ nguyên tiền tố tại proxy, nơi phải hỗ trợ hai lần nâng cấp WebSocket đồng thời tới endpoint trình thực thi. Chỉ header chuyển tiếp không cấu hình địa chỉ công khai của Garcon.

## Worker kết nối ra ngoài {#worker-connects-outward}

1. Mở **Cài đặt > Máy chủ > Trình thực thi** và thêm một trình thực thi kết nối đến bộ điều khiển.
2. Lưu URL kết nối đầy đủ được tạo trong một tệp riêng tư hoặc bí mật dịch vụ trên worker. URL có phần `#secret=...`.
3. Khởi động worker với thông tin xác thực đó trong môi trường của nó, không phải đối số `--connect`:

```sh
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /srv/repos
```

Để xuất URL trên bộ điều khiển mà không in nó ra, hãy chạy `garcon-cli executor connection <executor-id> --output ./worker-connection.txt` với ID trình thực thi thực tế. Chuyển tệp mới một cách riêng tư tới worker. Lệnh từ chối ghi đè lên tệp đã tồn tại.

Dùng quyền `0600` và một tài khoản vận hành đáng tin cậy cho tệp thông tin xác thực. Garcon đọc và xóa biến này khỏi môi trường trước khi khởi động tiến trình con của nhà cung cấp và terminal, nhưng tiến trình đặc quyền và chẩn đoán dịch vụ vẫn có thể kiểm tra môi trường ban đầu.

## Bộ điều khiển kết nối đến listener {#controller-connects-to-a-listener}

Khởi động worker với chứng chỉ và khóa riêng tư mà tài khoản của nó đọc được:

```sh
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" --project-base-dir /srv/repos
```

Dùng lệnh sau để hiện thông tin xác thực listener hiện có:

```sh
garcon-executor connection-url \
  --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com:19781/executor
```

Dán URL đó vào một mục **Bộ điều khiển kết nối đến trình thực thi**. Lệnh hiển thị URL này không khởi động worker và không tạo thông tin xác thực. Đầu ra stdout chứa thông tin nhạy cảm. Hãy thay địa chỉ bind wildcard bằng một tên máy chủ truy cập được.

Đứng sau một proxy TLS được bảo vệ, hãy dùng `--no-tls` thay cho cả hai cờ TLS, giới hạn listener thô cho proxy và công bố URL `wss:` bên ngoài. Đừng kết hợp cờ TLS với `--no-tls`. Việc gia hạn chứng chỉ cần khởi động lại worker.

## Xác minh kết nối {#verify-the-connection}

Xác nhận độ sẵn sàng trong Trình thực thi. Thử duyệt thư mục trên đích, kiểm tra danh mục mô hình của nó, rồi bắt đầu một tác vụ vô hại trong thư mục dự định. Tình trạng kết nối chính và kết nối bulk là riêng biệt; hãy kiểm tra cả hai nếu cuộc trò chuyện hoạt động nhưng Tệp hoặc Git thì không.

Mọi kết nối đều dùng mã hóa bí mật chung Noise bắt buộc, kể cả kết nối `ws:`. TLS còn bảo vệ siêu dữ liệu truyền tải bên ngoài và danh tính chứng chỉ. Đừng bật chứng chỉ chưa được xác minh như một cách sửa thường xuyên cho tên máy chủ sai hay thiếu CA. Xem [bảo mật](/vi/security/).

Để kiểm tra một ứng dụng đang chạy, hãy [xem trước thay đổi từ xa từ điện thoại của bạn](/vi/browser/#preview-a-remote-change-from-your-phone). Giữ máy chủ phát triển chỉ lắng nghe trên localhost của worker và mở tab trên worker đó.

## Quyền CLI {#cli-grants}

Trong **Cài đặt > Máy chủ > Trình thực thi**, hãy theo liên kết **Quyền** của worker từ xa và mở **Quy tắc CLI**. Để chúng ở **Tắt** trừ khi các tiến trình chạy dưới tài khoản worker cần phát lệnh CLI của Garcon. Quy tắc Script của worker được sửa trên cùng trang và áp dụng độc lập.

| Mẫu có sẵn | Thao tác |
| --- | --- |
| Tắt | Từ chối quyền truy cập CLI của worker. Mặc định tích hợp cho trình thực thi mới, vẫn có thể chạy tác nhân từ xa. |
| Chỉ đọc | Cho phép siêu dữ liệu cuộc trò chuyện, bản ghi hội thoại, đọc ticket và đọc lịch chạy. |
| Đặc quyền | Cho phép mọi thao tác ngoại trừ **Bảo trì không gian làm việc**, và tắt **Cho phép quản trị trình thực thi**. |
| Quản trị | Cho phép mọi thao tác. |
| Tùy chỉnh | Đặt từng thao tác thành **Cho phép** hoặc **Từ chối**. Việc sửa một mẫu có sẵn sẽ chọn Tùy chỉnh. |

Mỗi mẫu có sẵn kết hợp với một phạm vi trong **CLI được làm việc ở đâu?**

| Phạm vi | Thao tác trực tiếp trên đích đã biết | Danh sách và tìm kiếm cuộc trò chuyện | Lịch chạy dùng chung |
| --- | --- | --- | --- |
| Chỉ trình thực thi này | Trình thực thi gốc | Trình thực thi gốc | Ngoài phạm vi |
| Truy cập trực tiếp các trình thực thi khác | Mọi trình thực thi | Trình thực thi gốc | Ngoài phạm vi |
| Mọi trình thực thi, bao gồm tìm kiếm dùng chung | Mọi trình thực thi | Mọi trình thực thi | Tùy thuộc lịch chạy và các quyền liên quan |

Trình thực thi đang chạy CLI là gốc, và các quy tắc này chỉ thuộc về worker đó. **Chỉ trình thực thi này** giới hạn các thao tác cuộc trò chuyện nhắm tới một trình thực thi vào chính các cuộc trò chuyện của worker. **Truy cập trực tiếp các trình thực thi khác** cũng cho phép một cuộc trò chuyện hoặc trình thực thi đã biết trên bất kỳ máy nào, kể cả Local, trong khi danh sách và tìm kiếm vẫn ở worker. **Mọi trình thực thi, bao gồm tìm kiếm dùng chung** cũng liệt kê và tìm kiếm trên các trình thực thi. Mỗi thao tác vẫn cần quy tắc riêng của nó được đặt thành **Cho phép**. Các thao tác được cấp riêng không có đích trình thực thi, như đọc và cập nhật ticket, tiếp cận dữ liệu toàn không gian làm việc trong mọi phạm vi. Mặc định tích hợp cho trình thực thi mới là mọi thao tác bị từ chối và phạm vi **Chỉ trình thực thi này**. **Mặc định** trong cài đặt Trình thực thi đặt những gì trình thực thi mới nhận được. CLI trên Local là riêng biệt. Nó dùng kết nối riêng tư tới bộ điều khiển và không có quy tắc CLI.

Khi **Bắt đầu và tiếp tục cuộc trò chuyện** được cho phép, worker có thể bắt đầu một lượt trên cuộc trò chuyện trong phạm vi qua `resume-async` với chế độ `manualBypass` hoặc `bypassPermissions` đã lưu của cuộc trò chuyện, ngay cả khi **Phản hồi yêu cầu cấp quyền của nhà cung cấp** và **Điều khiển cuộc trò chuyện đang chạy** bị từ chối. Cả hai lệnh tiếp tục cũng cần **Siêu dữ liệu cuộc trò chuyện và đoạn mẫu** và **Đọc bản ghi hội thoại**. **Điều khiển cuộc trò chuyện đang chạy** là bắt buộc để định hướng và đọc biên nhận. Xem [tiếp tục qua gateway](/vi/cli/#resuming-through-an-executor-gateway).

**Cho phép quản trị trình thực thi** là một công tắc riêng và mặc định tắt. Nếu không có nó, worker không thể tiết lộ thông tin xác thực kết nối hay gán nhà cung cấp. Xem [ranh giới quyền](/vi/permissions/#keep-boundaries-explicit) và [đích của CLI](/vi/cli/#runtime-and-execution-target).

## Worker Docker {#docker-workers}

Dùng tệp `docker-compose.executor.yml` độc lập của kho mã với Compose 2.30 trở lên, một tệp `executor.env` riêng tư và các volume worker riêng. Đừng kết hợp nó với tệp Compose của bộ điều khiển hay dùng chung trạng thái. [Worker Docker](/vi/executor-docker/) có đủ công thức cho cả hai hướng.
