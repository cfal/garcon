---
title: "Worker Docker"
description: "Chạy container trình thực thi Garcon với trạng thái bền riêng, cấu hình một trong hai chiều kết nối và xác minh độ sẵn sàng."
---

Dùng cùng bản sửa đổi image cho bộ điều khiển và mọi worker. Tệp `docker-compose.executor.yml` độc lập yêu cầu Docker Compose 2.30 trở lên và giữ các volume của worker tách biệt với trạng thái bộ điều khiển.

## Chuẩn bị worker chủ động kết nối {#prepare-a-dialing-worker}

Công thức này yêu cầu một [reverse proxy HTTPS](/vi/deployment/#reverse-proxy) mà worker truy cập được. Hãy chuyển tiếp cả hai kết nối WebSocket đến bộ điều khiển. Đặt URL HTTPS bên ngoài trong tệp `.env` của bộ điều khiển, thay tên máy chủ ví dụ bằng tên của bạn.

```dotenv
GARCON_PUBLIC_URL=https://garcon.example.com
```

Nếu thiếu cài đặt đó, listener wildcard của container công bố `ws://127.0.0.1` trên cổng bộ điều khiển. Từ phía worker, địa chỉ đó trỏ ngược lại chính worker.

Hãy tạo lại bộ điều khiển trước khi tạo URL kết nối. Từ bản checkout của bộ điều khiển, hãy chạy

```sh
docker compose up --no-build -d garcon
docker compose exec garcon garcon-cli executor create \
  --label 'Build machine' --direction executor-connects
```

Thay `<executor-id>` ở mọi nơi bằng UUID được trả về, bỏ dấu ngoặc nhọn. Hãy xuất kết nối vào một tệp môi trường riêng tư mới mà không hiển thị nó:

```sh
(
  set -euC
  umask 077
  printf 'GARCON_CONTROLLER_URL=' > executor.env
  docker compose exec -T garcon garcon-cli executor connection <executor-id> >> executor.env
)
```

Chuyển tệp đó một cách an toàn tới máy chủ worker với quyền chỉ chủ sở hữu. Giữ nó ngoài hệ thống kiểm soát phiên bản và nhật ký thông thường. Đặt `GARCON_EXECUTOR_ENV_FILE` để dùng một đường dẫn riêng tư bên ngoài bản checkout. Quản trị viên container có thể xem bí mật môi trường; điều này không cô lập thông tin xác thực khỏi họ.

Trên máy chủ worker, hãy dùng một bản checkout có chứa tệp Compose và cấu hình `.env`:

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

Xác nhận worker truy cập được proxy và tin cậy chứng chỉ TLS của nó trước khi khởi động container. Dùng image `sha-<full commit SHA>` được ghim khớp để triển khai lặp lại được. Thư mục dự án phải truy cập được bởi UID/GID 1000 và xuất hiện là `/projects` bên trong container.

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml pull executor
docker compose -p garcon-worker -f docker-compose.executor.yml up --no-build -d
```

Đừng kết hợp tệp này với tệp Compose của bộ điều khiển. Dùng tên dự án riêng cho mỗi worker độc lập. Công thức độc lập không công bố cổng nào vì worker này kết nối ra ngoài.

## Chạy worker lắng nghe {#run-a-listening-worker}

Tạo `executor-listen.yml` cạnh các tệp Compose. Hãy bỏ nguồn thông tin xác thực dành cho worker chủ động kết nối thay vì cấu hình cả hai chiều:

```yaml
services:
  executor:
    env_file: !reset []
    environment:
      GARCON_CONTROLLER_URL: ""
    command:
      - garcon-executor
      - --project-base-dir
      - /projects
      - --listen
      - "19781"
      - --bind-address
      - 0.0.0.0
      - --tls-cert
      - /run/executor-tls/fullchain.pem
      - --tls-private-key
      - /run/executor-tls/key.pem
    ports:
      - "19781:19781"
    volumes:
      - /private/executor-tls:/run/executor-tls:ro
```

Hạn chế lưu lượng vào chỉ từ bộ điều khiển. Hãy để tài khoản container không phải root đọc được các tệp TLS trong khi giữ khóa riêng tư. Dùng cả hai tệp cho mọi lệnh trong chế độ này:

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml up --no-build -d
```

Hiện URL listener vào một tệp riêng tư mới, không phải bản ghi terminal:

```sh
(
  set -euC
  umask 077
  mkdir -p "$HOME/.config/garcon-onboarding"
  docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml \
    exec -T executor garcon-executor connection-url \
    --advertise-url wss://worker.example.com:19781/executor \
    > "$HOME/.config/garcon-onboarding/listener-connection.txt"
)
```

Chuyển tệp một cách an toàn tới người vận hành bộ điều khiển, rồi đăng ký nó từ máy chủ bộ điều khiển:

```sh
docker compose exec -T garcon garcon-cli executor create \
  --label 'Listening worker' --direction controller-connects \
  --connection-url - < "$HOME/.config/garcon-onboarding/listener-connection.txt"
```

Đứng sau một proxy TLS được bảo vệ, hãy thay cả hai cờ TLS bằng `--no-tls`, giới hạn địa chỉ bind trên máy chủ backend cho proxy và công bố URL `wss:` bên ngoài. Khởi động lại worker sau khi gia hạn chứng chỉ.

## Xác minh và cấp quyền {#verify-and-authorize}

Từ bộ điều khiển:

```sh
docker compose exec garcon garcon-cli executor wait <executor-id> --ready --timeout 60
```

Gán các hồ sơ API cần thiết và xác thực tác nhân gốc trên worker. Thử duyệt `/projects`, rồi chạy một tác vụ vô hại. Để [quy tắc CLI](/vi/executors/connect/#cli-grants) của worker ở **Tắt** trừ khi tiến trình trong container cần điều khiển Garcon qua CLI. **Cho phép quản trị trình thực thi** là một công tắc riêng.

## Lưu bền và nâng cấp {#persist-and-upgrade}

Trạng thái worker nằm dưới `/home/garcon/.garcon/executor` trong volume riêng của nó. Trạng thái gốc của tác nhân, SSH, Git và kỹ năng dùng các volume worker độc lập. Việc tạo lại image giữ chúng; việc xóa volume thì không. Hãy thêm runtime ngôn ngữ của dự án vào một image phái sinh vì công cụ cài trên máy chủ không khả dụng bên trong container.

Pull image mới và tạo lại worker với cùng bản sửa đổi đã chọn như bộ điều khiển. Kiểm tra độ sẵn sàng và tình trạng kết nối bulk trước khi tiếp tục công việc. Đừng trông chờ vào việc khởi động lại để khôi phục các lượt đang hoạt động hay các phản hồi thao tác thay đổi chưa được gửi.
