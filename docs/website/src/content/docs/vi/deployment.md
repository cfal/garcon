---
title: "Triển khai và mạng"
description: "Đưa Garcon ra ngoài an toàn qua HTTPS, giữ đúng tiền tố URL và nâng cấp WebSocket, và cấu hình địa chỉ công khai của bộ điều khiển và worker."
---

Chạy bộ điều khiển trên một máy bạn tin cậy, rồi chỉ mở những endpoint mà trình duyệt và worker của bạn cần. Garcon là không gian làm việc dành cho một người dùng với xác thực được bật theo mặc định.

## Truy cập cục bộ và từ xa {#local-and-remote-access}

Bộ điều khiển mặc định lắng nghe trên `127.0.0.1:8080`. Với proxy trên cùng máy, hãy giữ nguyên cấu hình bind loopback đó. Với container hoặc proxy được bảo vệ riêng, hãy bind vào giao diện mạng truy cập được và hạn chế truy cập backend bằng quy tắc tường lửa hoặc mạng.

```sh
garcon-controller --bind-address 127.0.0.1 --port 8080 \
  --public-url https://garcon.example.com
```

Hoàn tất thiết lập tài khoản qua loopback trước khi mở truy cập công khai. Sau đó xác nhận đăng nhập qua URL công khai. Dùng HTTPS cho truy cập trình duyệt từ xa. Đừng dùng cơ chế bỏ qua xác thực dành cho môi trường cục bộ tin cậy cho máy chủ hướng ra Internet.

## Reverse proxy {#reverse-proxy}

Garcon dùng HTTP thông thường cùng nâng cấp WebSocket. Một proxy đầy đủ phải chuyển tiếp endpoint `/ws` của trình duyệt và các endpoint trình thực thi, không chỉ trang chủ. Trình thực thi từ xa mở hai socket đồng thời tới cùng endpoint cho điều khiển chính và lưu lượng bulk.

Với nginx đã cấu hình TLS, hãy định nghĩa bảng ánh xạ nâng cấp trong ngữ cảnh `http`:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    '' close;
}
```

Bên trong `server` HTTPS, hãy giữ nguyên đường dẫn và header nâng cấp:

```nginx
client_max_body_size 50m;

location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $connection_upgrade;
    proxy_read_timeout 3600s;
}
```

Các khối này giả định việc cấp chứng chỉ, chuyển hướng HTTP sang HTTPS và kiểm soát truy cập được cấu hình riêng. Header chuyển tiếp không quyết định URL công khai của Garcon; hãy tự đặt `--public-url`.

Để giới hạn tần suất theo địa chỉ máy khách khi đứng sau một proxy nginx đáng tin cậy duy nhất, hãy thêm các chỉ thị này bên trong location và khởi động bộ điều khiển với `--trust-proxy`. Chỉ bật điều này khi máy khách không thể truy cập backend trực tiếp và proxy ghi đè cả hai header.

```nginx
proxy_set_header X-Forwarded-For $remote_addr;
proxy_set_header X-Real-IP $remote_addr;
```

Giới hạn thân yêu cầu khớp với giới hạn yêu cầu mặc định 50 MiB của Garcon (`GARCON_MAX_REQUEST_BODY_SIZE=52428800`). Hãy giữ giới hạn proxy tương ứng nếu bạn thay đổi cài đặt đó. Giới hạn mặc định 1 MiB của nginx có thể từ chối tệp đính kèm và lưu tệp với HTTP 413 trước khi Garcon nhận được chúng; giới hạn riêng cho từng tệp đính kèm vẫn áp dụng.

## Tiền tố đường dẫn {#path-prefixes}

Cùng ứng dụng đã dựng có thể chạy tại một đường dẫn gắn lồng nhau mà không cần dựng lại:

```sh
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

Dùng `location /tools/garcon/` với `proxy_pass http://127.0.0.1:8080` và không có dấu gạch chéo cuối trên `proxy_pass`. Giữ nguyên tiền tố gốc; đừng cắt bỏ nó hay viết lại thân phản hồi. Đường dẫn gắn không có dấu gạch chéo cuối chuyển hướng sang dạng có dấu gạch chéo, giữ nguyên truy vấn. Các yêu cầu ngoài đường dẫn gắn đã cấu hình trả về 404.

Đường dẫn của URL công khai phải khớp với đường dẫn cơ sở. Header chuyển tiếp không suy ra việc viết lại đường dẫn. Hãy chạy bản build production qua Garcon, không qua máy chủ tĩnh thông thường hay `vite preview`, vì Garcon chèn đường dẫn gắn runtime.

Một nguồn gốc được dành cho một bản cài đặt Garcon. Tiền tố URL không cô lập bộ nhớ trình duyệt. Khi chuyển một bản cài đặt sang tiền tố khác, hãy đóng các tab của nó và xóa service worker cùng dữ liệu trang web cũ. Việc này gỡ tùy chọn và bản nháp cục bộ trong trình duyệt, không gỡ cuộc trò chuyện trên máy chủ.

## Mạng của worker {#worker-networking}

URL trình thực thi công khai có thể dùng đường dẫn và chuỗi truy vấn tùy chỉnh. Hãy định tuyến cả hai lần nâng cấp WebSocket đến đường dẫn nội bộ phù hợp. Worker chủ động kết nối bộ điều khiển cần truy cập `/executor/<executor-id>` dưới đường dẫn gắn đã cấu hình. Bộ điều khiển chủ động kết nối một worker đang lắng nghe sẽ dùng endpoint `/executor` của worker đó, hoặc đường dẫn proxy đã cấu hình của nó. Đừng mở các tuyến bộ điều khiển không liên quan chỉ để kết nối một worker.

Giữ xác minh chứng chỉ TLS được bật. Với worker đứng sau một thiết bị kết thúc TLS, chỉ dùng `--no-tls` trên backend được bảo vệ của nó và công bố endpoint `wss:` bên ngoài. Mã hóa Noise không bảo vệ HTTP của trình duyệt hay che siêu dữ liệu truyền tải bên ngoài. Xem [Kết nối một máy](/vi/executors/connect/).

## Xác minh triển khai {#verify-a-deployment}

Kiểm tra đăng nhập, một cuộc trò chuyện thông thường, một terminal tương tác và việc đọc tệp qua URL công khai. Kết nối một worker và kiểm tra cả độ sẵn sàng chính lẫn tình trạng kết nối bulk. Tải lại một URL nằm sâu trong ứng dụng. Kiểm tra URL chia sẻ và onboarding được tạo có đúng scheme, máy chủ và tiền tố trước khi phân phát.
