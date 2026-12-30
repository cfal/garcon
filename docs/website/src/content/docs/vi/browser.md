---
title: "Tab trình duyệt"
description: "Xem trước ứng dụng trên trình thực thi của nó, tiếp quản một tab trình duyệt dùng chung và trả lại cho tác nhân."
---

Chạy máy chủ phát triển của bạn trong [terminal](/vi/terminals/). Chọn **Tab trình duyệt mới** trên cùng trình thực thi và nhập URL của ứng dụng, ví dụ `http://localhost:5173`. Một tab từ xa truy cập trực tiếp localhost của máy đó.

Nếu trình duyệt không khả dụng, hãy kiểm tra kết nối trình thực thi và cài Chromium hoặc Chrome trên máy đó. Bạn có thể đặt `GARCON_BROWSER_EXECUTABLE` thành đường dẫn tệp thực thi. Trình thực thi Linux và macOS hỗ trợ tab trình duyệt.

## Xem trước thay đổi từ xa từ điện thoại của bạn {#preview-a-remote-change-from-your-phone}

Để tác nhân điều hướng, trang web phải cho phép tác nhân truy cập. Trong [quy tắc CLI](/vi/executors/connect/#cli-grants) của worker, **Tùy chỉnh** với **Bắt đầu và tiếp tục cuộc trò chuyện** được phép cho **Chỉ trình thực thi này** là đủ. Điều này cũng cho phép tài khoản worker bắt đầu và tiếp tục cuộc trò chuyện.

1. [Kết nối một worker Linux hoặc macOS](/vi/executors/connect/#verify-the-connection) đã cài Chromium hoặc Chrome. Mở terminal trên worker đó trong thư mục dự án và khởi động máy chủ phát triển. Giữ nó chạy và ghi lại cổng.
2. Trong một cuộc trò chuyện trên worker đó, hãy nhờ một tác nhân có quyền shell dùng `garcon-cli browser open http://localhost:5173`, điều hướng đến màn hình đã thay đổi và để tab mở dưới quyền điều khiển của tác nhân. Thay cổng bằng cổng máy chủ của bạn. Worker truy cập địa chỉ loopback của chính nó, nên bạn có thể giữ máy chủ chỉ lắng nghe trên localhost.
3. Trên điện thoại, mở cùng không gian làm việc Garcon. Trong **Cài đặt > Ứng dụng > Giao diện > Thanh điều hướng trên thiết bị di động**, bật **Trình duyệt**. Nhấn **Trình duyệt** trên thanh dưới và chọn tab của tác nhân trong **Tab trình duyệt đang mở**. Kiểm tra nhãn trình thực thi.
4. Nhấn **Tiếp quản điều khiển**. Thử tương tác đã thay đổi, chẳng hạn lọc danh sách rồi xóa bộ lọc. Khi xong, nhấn **Để tác nhân tiếp tục**. Trên màn hình hẹp, mở **Thao tác với chế độ xem** để tìm nó.

Để xem trước thủ công khi quyền truy cập CLI đang tắt, nhấn **Trình duyệt > Tab trình duyệt mới**, chọn worker nếu được nhắc và nhập URL localhost.

## Chia sẻ quyền điều khiển {#share-control}

Mở tab của tác nhân để xem. Chọn **Tiếp quản điều khiển** để tự tương tác với trang, rồi chọn **Để tác nhân tiếp tục** khi xong. Tác nhân không thể cướp quyền điều khiển khỏi bạn.

Mỗi trình thực thi hỗ trợ tám tab. Mọi người trong không gian làm việc dùng chung các tab và hồ sơ trình duyệt tạm thời của nó, kể cả các phiên đã đăng nhập. Đóng một tab không xóa cookie. Trình duyệt dừng 60 giây sau khi tab cuối cùng đóng lại. Hãy dùng tài khoản thử nghiệm và đăng xuất khi xong.

## Điều khiển tab từ CLI {#drive-a-tab-from-the-cli}

Thay `TAB_ID` bằng ID từ lệnh open và `e12` bằng một tham chiếu từ bản chụp hiện tại.

```sh
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser snapshot TAB_ID
garcon-cli browser click TAB_ID e12
garcon-cli browser release TAB_ID
```

Sau khi điều hướng, hãy tạo bản chụp mới trước khi chọn phần tử khác. Dùng `garcon-cli browser tabs` để kiểm tra người đang giữ quyền điều khiển và các hộp thoại đang mở. Lặp lại `--executor <uuid>` trên mọi lệnh khi nhắm tới máy khác.

Ngay cả người chạy CLI cũng tuân theo các quy tắc **Quyền truy cập trình duyệt của tác nhân** trong Cài đặt. Mặc định cho phép truy cập trang web và tải xuống, đồng thời từ chối tải lên. Hãy xem lại các ngoại lệ theo trang web trước khi bàn giao một tab đã đăng nhập. Các quy tắc này điều chỉnh thao tác CLI, không điều chỉnh tương tác trực tiếp của bạn với tab.
